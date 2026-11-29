//! Vello on the GPU, or on the CPU when the GPU cannot present to the
//! window. Whether it can is only known once the window exists, so this
//! renderer decides in [`ShellRenderer::resume`]: it asks wgpu for a device
//! compatible with the window's surface and for the surface format and
//! alpha modes the GPU renderer needs. Without them it draws with Vello on
//! the CPU from then on, where the GPU renderer would have panicked.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyrender::{RenderContext, RendererConfig, ResourceId, WindowHandle, WindowRenderer};
use anyrender_vello_cpu::VelloCpuWindowRenderer;
use anyrender_vello_gpu::VelloGpuWindowRenderer;
use anyrender_vello_gpu::wgpu::TextureFormat;
use blitz_shell::{ScenePaint, ShellRenderer};

use crate::RendererOptions;

/// The surface format anyrender_vello_gpu renders to off Android.
const GPU_FORMAT: TextureFormat = TextureFormat::Bgra8Unorm;

enum Backend {
    Gpu(VelloGpuWindowRenderer),
    Cpu(VelloCpuWindowRenderer),
}

/// Vello on the GPU until the window's surface says otherwise, then Vello on
/// the CPU. Clones share one renderer, as the window and the document's
/// context do.
#[derive(Clone)]
pub struct GpuOrCpuRenderer {
    backend: Rc<RefCell<Backend>>,
    /// What the CPU renderer is built with, if it comes to that.
    cpu_config: RendererConfig,
}

impl GpuOrCpuRenderer {
    pub(crate) fn new(options: RendererOptions) -> Self {
        let mut cpu_config = RendererConfig::default();
        cpu_config.base_color = options.base_color;
        cpu_config.composite_alpha_mode = options.alpha_mode;
        let gpu = crate::dioxus_renderer::vello_gpu_renderer(options);
        Self {
            backend: Rc::new(RefCell::new(Backend::Gpu(gpu))),
            cpu_config,
        }
    }
}

/// Whether the GPU renderer can present to `window`: the checks it would
/// otherwise make with `expect`.
fn gpu_presents_to(window: &Arc<dyn WindowHandle>) -> Result<(), String> {
    let context = wgpu_context::WGPUContext::new();
    let surface = context
        .instance
        .create_surface(Arc::clone(window))
        .map_err(|error| format!("no wgpu surface for the window: {error}"))?;
    let device = pollster::block_on(context.create_device_handle(Some(&surface)))
        .map_err(|error| format!("no wgpu device presents to the window: {}", error.to_string().trim()))?;
    let capabilities = surface.get_capabilities(&device.adapter);
    if !capabilities.formats.contains(&GPU_FORMAT) {
        return Err(format!(
            "the window's surface on {:?} offers no {GPU_FORMAT:?}",
            device.adapter.get_info().name
        ));
    }
    if capabilities.alpha_modes.is_empty() {
        return Err(format!(
            "the window's surface on {:?} offers no alpha mode",
            device.adapter.get_info().name
        ));
    }
    Ok(())
}

impl RenderContext for GpuOrCpuRenderer {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn Any>,
    ) -> Result<ResourceId, anyrender::RegisterResourceError> {
        match &mut *self.backend.borrow_mut() {
            Backend::Gpu(renderer) => renderer.try_register_custom_resource(resource),
            Backend::Cpu(renderer) => renderer.try_register_custom_resource(resource),
        }
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        match &mut *self.backend.borrow_mut() {
            Backend::Gpu(renderer) => renderer.unregister_resource(resource_id),
            Backend::Cpu(renderer) => renderer.unregister_resource(resource_id),
        }
    }

    fn renderer_specific_context(&self) -> Option<Box<dyn Any>> {
        match &*self.backend.borrow() {
            Backend::Gpu(renderer) => renderer.renderer_specific_context(),
            Backend::Cpu(renderer) => renderer.renderer_specific_context(),
        }
    }
}

impl ShellRenderer for GpuOrCpuRenderer {
    fn resume<F: FnOnce() + 'static>(
        &mut self,
        window: Arc<dyn WindowHandle>,
        width: u32,
        height: u32,
        on_ready: F,
    ) {
        let mut backend = self.backend.borrow_mut();
        if let Backend::Gpu(_) = &*backend
            && let Err(why) = gpu_presents_to(&window)
        {
            #[cfg(feature = "tracing")]
            tracing::warn!("drawing with Vello on the CPU: {why}");
            #[cfg(not(feature = "tracing"))]
            eprintln!("dioxus-native: drawing with Vello on the CPU: {why}");
            *backend = Backend::Cpu(crate::dioxus_renderer::vello_cpu_window_renderer(
                self.cpu_config.clone(),
            ));
        }
        match &mut *backend {
            Backend::Gpu(renderer) => {
                WindowRenderer::resume(renderer, window, width, height, on_ready)
            }
            Backend::Cpu(renderer) => {
                WindowRenderer::resume(renderer, window, width, height, on_ready)
            }
        }
    }

    fn complete_resume(&mut self) -> bool {
        match &mut *self.backend.borrow_mut() {
            Backend::Gpu(renderer) => WindowRenderer::complete_resume(renderer),
            Backend::Cpu(renderer) => WindowRenderer::complete_resume(renderer),
        }
    }

    fn suspend(&mut self) {
        match &mut *self.backend.borrow_mut() {
            Backend::Gpu(renderer) => WindowRenderer::suspend(renderer),
            Backend::Cpu(renderer) => WindowRenderer::suspend(renderer),
        }
    }

    fn is_active(&self) -> bool {
        match &*self.backend.borrow() {
            Backend::Gpu(renderer) => WindowRenderer::is_active(renderer),
            Backend::Cpu(renderer) => WindowRenderer::is_active(renderer),
        }
    }

    fn is_pending(&self) -> bool {
        match &*self.backend.borrow() {
            Backend::Gpu(renderer) => WindowRenderer::is_pending(renderer),
            Backend::Cpu(renderer) => WindowRenderer::is_pending(renderer),
        }
    }

    fn set_size(&mut self, width: u32, height: u32) {
        match &mut *self.backend.borrow_mut() {
            Backend::Gpu(renderer) => WindowRenderer::set_size(renderer, width, height),
            Backend::Cpu(renderer) => WindowRenderer::set_size(renderer, width, height),
        }
    }

    fn paint(&mut self, paint: impl ScenePaint) {
        match &mut *self.backend.borrow_mut() {
            Backend::Gpu(renderer) => renderer.render(|scene| paint.paint(scene)),
            Backend::Cpu(renderer) => renderer.render(|scene| paint.paint(scene)),
        }
    }

    fn paint_timing(&self) -> Option<anyrender::PaintTiming> {
        match &*self.backend.borrow() {
            Backend::Gpu(renderer) => WindowRenderer::paint_timing(renderer),
            Backend::Cpu(renderer) => WindowRenderer::paint_timing(renderer),
        }
    }

    fn on_present(&mut self, notify: Box<dyn Fn()>) {
        match &mut *self.backend.borrow_mut() {
            Backend::Gpu(renderer) => WindowRenderer::on_present(renderer, notify),
            Backend::Cpu(renderer) => WindowRenderer::on_present(renderer, notify),
        }
    }
}
