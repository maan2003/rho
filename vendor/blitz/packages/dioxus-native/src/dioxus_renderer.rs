use std::rc::Rc;
use std::sync::Arc;
use std::{any::Any, cell::RefCell};

use anyrender::{CompositeAlphaMode, RenderContext, RendererConfig, WindowRenderer};
use peniko::Color;

// Renderer imports
cfg_if::cfg_if! {
    if #[cfg(feature = "vello")] {
        use anyrender_vello::{
            VelloRendererOptions as InnerRendererOptions, VelloWindowRenderer as InnerRenderer,
        };
    } else if #[cfg(feature = "vello-cpu-base")] {
        use anyrender_vello_cpu::VelloCpuWindowRenderer as InnerRenderer;
    } else if #[cfg(feature = "skia")] {
        use anyrender_skia::SkiaWindowRenderer as InnerRenderer;
    } else if #[cfg(feature = "skia-raster-base")] {
        use anyrender_skia::raster::SkiaRasterWindowRenderer as InnerRenderer;
    } else if #[cfg(all(feature = "vello-gpu", target_arch = "wasm32"))] {
        // WebGL2 rather than WebGPU, so wasm builds render in every browser.
        // `features`/`limits` are ignored by this renderer.
        use anyrender_vello_gpu::{
            VelloGpuRendererOptions as InnerRendererOptions,
            VelloGpuWebGlWindowRenderer as InnerRenderer,
        };
    } else if #[cfg(feature = "vello-gpu")] {
        use anyrender_vello_gpu::{
            VelloGpuRendererOptions as InnerRendererOptions, VelloGpuWindowRenderer as InnerRenderer,
        };
    } else {
        compile_error!("At least one renderer feature must be enabled");
    }
}

// The wgpu types are exported whenever a wgpu renderer feature is enabled, even if
// a higher-precedence renderer is the active one.
#[cfg(feature = "vello")]
pub use anyrender_vello::wgpu::{Features, Limits};
#[cfg(all(feature = "vello-gpu", not(feature = "vello")))]
pub use anyrender_vello_gpu::wgpu::{Features, Limits};

/// A renderer picked at run time, when both `vello-gpu` and a `vello-cpu-*`
/// feature are built in: an application that draws on the GPU where it can
/// and on the CPU where it cannot. See [`crate::Config::with_renderer`] and
/// [`crate::probe_gpu`]. Without it, the build's features pick one.
#[cfg(all(
    feature = "vello-gpu",
    feature = "vello-cpu-base",
    not(target_arch = "wasm32")
))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    /// `anyrender_vello_gpu` on a wgpu device, or `anyrender_vello_cpu`
    /// when no device presents to the window's surface
    /// ([`crate::GpuOrCpuRenderer`]).
    VelloGpu,
    /// `anyrender_vello_cpu`, presented the way the `vello-cpu-*` feature says.
    VelloCpu,
}

/// The adapter and device the GPU renderer would get, found without a
/// window: what an application measures before it picks a [`Renderer`].
/// It asks the way the renderer does (`WGPU_ADAPTER_NAME` and `WGPU_BACKEND`
/// apply), so a device found here is the one it would draw with, though
/// whether it presents to the window's surface is only known once there is
/// one.
#[cfg(all(feature = "vello-gpu", not(target_arch = "wasm32")))]
pub fn probe_gpu() -> Result<anyrender_vello_gpu::wgpu::AdapterInfo, wgpu_context::WgpuContextError> {
    let context = wgpu_context::WGPUContext::new();
    let device = pollster::block_on(context.create_device_handle(None))?;
    Ok(device.adapter.get_info())
}

/// Renderer configuration for [`DioxusNativeWindowRenderer`].
///
/// Fields that only apply to the GPU-backed `vello`/`vello-gpu` renderers
/// (`features`/`limits`) are only present when one of those features is enabled.
#[derive(Default)]
pub struct RendererOptions {
    /// Base (background) color used to clear each frame.
    pub base_color: Option<Color>,
    /// Alpha mode used when compositing the window surface.
    pub alpha_mode: Option<CompositeAlphaMode>,
    /// wgpu features to request from the GPU adapter.
    #[cfg(any(feature = "vello", feature = "vello-gpu"))]
    pub features: Option<Features>,
    /// wgpu limits to request from the GPU adapter.
    #[cfg(any(feature = "vello", feature = "vello-gpu"))]
    pub limits: Option<Limits>,
}

/// A window renderer shared between the window and the document's context.
/// `R` is the one the build's features pick unless the application picked a
/// [`Renderer`] at run time.
pub struct DioxusNativeWindowRenderer<R = InnerRenderer> {
    inner: Rc<RefCell<R>>,
}

impl<R> Clone for DioxusNativeWindowRenderer<R> {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
        }
    }
}

impl Default for DioxusNativeWindowRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl DioxusNativeWindowRenderer {
    pub fn new() -> Self {
        Self::with_options(RendererOptions::default())
    }

    #[cfg(any(feature = "vello-gpu", feature = "vello"))]
    pub fn with_features_and_limits(features: Option<Features>, limits: Option<Limits>) -> Self {
        Self::with_options(RendererOptions {
            features,
            limits,
            ..Default::default()
        })
    }

    /// Build a renderer from the given [`RendererOptions`].
    ///
    /// `base_color` and `alpha_mode` are forwarded to the active renderer via
    /// [`anyrender::RendererConfig`]; renderers that don't support a particular
    /// option simply ignore it. `features`/`limits` are only applied by the
    /// GPU-backed `vello`/`vello-gpu` renderers.
    pub fn with_options(options: RendererOptions) -> Self {
        let mut config = RendererConfig::default();
        config.base_color = options.base_color;
        config.composite_alpha_mode = options.alpha_mode;

        cfg_if::cfg_if! {
            if #[cfg(any(
                feature = "vello",
                all(
                    feature = "vello-gpu",
                    not(any(feature = "vello-cpu-base", feature = "skia", feature = "skia-raster-base"))
                )
            ))] {
                let mut inner_options: InnerRendererOptions = config.into();
                if let Some(features) = options.features {
                    inner_options = inner_options.features(features);
                }
                if let Some(limits) = options.limits {
                    inner_options = inner_options.limits(limits);
                }
                #[cfg(not(feature = "vello"))]
                {
                    inner_options = inner_options.glyph_caching(true);
                }
                let inner_renderer = InnerRenderer::with_options(inner_options);
            } else if #[cfg(all(feature = "vello-cpu-base", not(feature = "vello")))] {
                let inner_renderer = vello_cpu_window_renderer(config);
            } else {
                let inner_renderer = InnerRenderer::with_options(config);
            }
        }

        Self::with_inner_renderer(inner_renderer)
    }

    fn with_inner_renderer(inner_renderer: InnerRenderer) -> Self {
        Self {
            inner: Rc::new(RefCell::new(inner_renderer)),
        }
    }
}

#[cfg(all(
    feature = "vello-gpu",
    feature = "vello-cpu-base",
    not(target_arch = "wasm32")
))]
/// The GPU renderer, whatever the build's features would pick.
pub(crate) fn vello_gpu_renderer(
    options: RendererOptions,
) -> anyrender_vello_gpu::VelloGpuWindowRenderer {
    let mut config = RendererConfig::default();
    config.base_color = options.base_color;
    config.composite_alpha_mode = options.alpha_mode;
    let mut inner_options: anyrender_vello_gpu::VelloGpuRendererOptions = config.into();
    if let Some(features) = options.features {
        inner_options = inner_options.features(features);
    }
    if let Some(limits) = options.limits {
        inner_options = inner_options.limits(limits);
    }
    // Glyphs are rasterized once into the atlas, not from their outlines on
    // every frame.
    inner_options = inner_options.glyph_caching(true);
    anyrender_vello_gpu::VelloGpuWindowRenderer::with_options(inner_options)
}

/// Vello's CPU renderer for a window, with glyphs rasterized once into its
/// atlas rather than from their outlines on every frame.
#[cfg(feature = "vello-cpu-base")]
pub(crate) fn vello_cpu_window_renderer(
    config: RendererConfig,
) -> anyrender_vello_cpu::VelloCpuWindowRenderer {
    use anyrender::ImageRenderer as _;
    let mut renderer = anyrender_vello_cpu::VelloCpuImageRenderer::new(0, 0);
    renderer.set_glyph_caching(true);
    anyrender_vello_cpu::VelloCpuWindowRenderer::with_options_and_renderer(renderer, config)
}

#[cfg(all(
    feature = "vello-gpu",
    feature = "vello-cpu-base",
    not(target_arch = "wasm32")
))]
impl DioxusNativeWindowRenderer<anyrender_vello_cpu::VelloCpuWindowRenderer> {
    /// The CPU renderer, whatever the build's features would pick.
    /// `features` and `limits` are the GPU's and are ignored.
    pub fn vello_cpu(options: RendererOptions) -> Self {
        let mut config = RendererConfig::default();
        config.base_color = options.base_color;
        config.composite_alpha_mode = options.alpha_mode;
        Self {
            inner: Rc::new(RefCell::new(vello_cpu_window_renderer(config))),
        }
    }
}

impl<R: RenderContext> RenderContext for DioxusNativeWindowRenderer<R> {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn Any>,
    ) -> Result<anyrender::ResourceId, anyrender::RegisterResourceError> {
        self.inner
            .borrow_mut()
            .try_register_custom_resource(resource)
    }

    fn unregister_resource(&mut self, resource_id: anyrender::ResourceId) {
        self.inner.borrow_mut().unregister_resource(resource_id)
    }

    fn renderer_specific_context(&self) -> Option<Box<dyn Any>> {
        self.inner.borrow_mut().renderer_specific_context()
    }
}
impl<R: WindowRenderer + 'static> WindowRenderer for DioxusNativeWindowRenderer<R> {
    type ScenePainter<'a>
        = <R as WindowRenderer>::ScenePainter<'a>
    where
        Self: 'a;

    fn resume<F: FnOnce() + 'static>(
        &mut self,
        window: Arc<dyn anyrender::WindowHandle>,
        width: u32,
        height: u32,
        on_ready: F,
    ) {
        self.inner
            .borrow_mut()
            .resume(window, width, height, on_ready)
    }

    fn complete_resume(&mut self) -> bool {
        self.inner.borrow_mut().complete_resume()
    }

    fn suspend(&mut self) {
        self.inner.borrow_mut().suspend()
    }

    fn is_active(&self) -> bool {
        self.inner.borrow().is_active()
    }

    fn is_pending(&self) -> bool {
        self.inner.borrow().is_pending()
    }

    fn set_size(&mut self, width: u32, height: u32) {
        self.inner.borrow_mut().set_size(width, height)
    }

    fn render<F: FnOnce(&mut Self::ScenePainter<'_>)>(&mut self, draw_fn: F) {
        self.inner.borrow_mut().render(draw_fn)
    }

    fn paint_timing(&self) -> Option<anyrender::PaintTiming> {
        self.inner.borrow().paint_timing()
    }

    fn on_present(&mut self, notify: Box<dyn Fn()>) {
        self.inner.borrow_mut().on_present(notify)
    }
}
