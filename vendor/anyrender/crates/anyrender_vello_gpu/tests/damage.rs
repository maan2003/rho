#![cfg(not(target_arch = "wasm32"))]
//! A frame drawn only where it differs from the last ([`paint_damage`]) over the last frame
//! has the pixels of the same frame drawn whole.

#[path = "../../anyrender_vello_cpu/tests/frames/mod.rs"]
mod frames;

use anyrender::Scene;
use anyrender::damage::{FrameDiff, PixelRect};
use anyrender_vello_gpu::{
    ExternalTextures, ImageCache, ImageManager, VelloGpuScenePainter, paint_damage,
};
use frames::{H, STEPS, W, first, first_difference, font, scene};
use vello_common::geometry::RectU16;
use vello_gpu::{RenderOptions, RenderSize, RenderTarget, RenderTargetConfig, Renderer, Resources};
use wgpu::TextureView;
use wgpu_context::{BufferRenderer, BufferRendererConfig, DeviceHandle};

/// A GPU renderer and a texture it draws frames into, which keeps the last
struct Target {
    handle: DeviceHandle,
    texture: BufferRenderer,
    renderer: Renderer,
    resources: Resources,
    depth: TextureView,
    cache: ImageCache,
    textures: ExternalTextures,
    diff: FrameDiff,
}

impl Target {
    fn new(handle: &DeviceHandle) -> Self {
        let texture = BufferRenderer::new(
            BufferRendererConfig {
                width: W,
                height: H,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            },
            handle.clone(),
            0,
        );
        let (renderer, resources) = Renderer::new(
            &handle.device,
            &handle.queue,
            &RenderTargetConfig {
                format: wgpu::TextureFormat::Rgba8Unorm,
                width: W as u16,
                height: H as u16,
            },
        );
        let depth = renderer.create_depth_texture_view(&RenderSize {
            width: W as u16,
            height: H as u16,
        });
        Self {
            handle: handle.clone(),
            texture,
            renderer,
            resources,
            depth,
            cache: ImageCache::default(),
            textures: ExternalTextures::default(),
            diff: FrameDiff::new(),
        }
    }

    /// Draws `scene` over the last frame where it differs, or whole if `whole`, and returns
    /// how many pixels were drawn and the frame's pixels
    fn update(&mut self, scene: Scene, whole: bool) -> (u32, Vec<u8>) {
        let frame = PixelRect::frame(W, H);
        let damage = self.diff.update(scene, W, H);
        let damage = if whole { vec![frame] } else { damage };
        if damage.is_empty() {
            return (0, self.pixels());
        }
        let mut gpu_scene = vello_gpu::Scene::new(W as u16, H as u16);
        let mut painter = VelloGpuScenePainter::new(
            &mut gpu_scene,
            ImageManager::new(
                &mut self.resources,
                &self.handle.device,
                &self.handle.queue,
                &mut self.cache,
                &mut self.textures,
            ),
            &self.handle,
        )
        .with_glyph_caching(true);
        let mut cleared = [RectU16::new(0, 0, 0, 0)];
        let options: RenderOptions<'_> =
            paint_damage(&self.diff, &damage, frame, &mut painter, &mut cleared);
        drop(painter);
        let drawn = u32::from(gpu_scene.width()) * u32::from(gpu_scene.height());
        let mut encoder = self
            .handle
            .device
            .create_command_encoder(&Default::default());
        self.renderer
            .render(
                &gpu_scene,
                &mut self.resources,
                &mut encoder,
                RenderTarget {
                    view: &self.texture.target_texture_view(),
                    depth_view: Some(&self.depth),
                },
                self.textures.bindings(),
                options,
            )
            .unwrap();
        ImageManager::new(
            &mut self.resources,
            &self.handle.device,
            &self.handle.queue,
            &mut self.cache,
            &mut self.textures,
        )
        .finish_frame();
        self.handle.queue.submit([encoder.finish()]);
        (drawn, self.pixels())
    }

    fn pixels(&self) -> Vec<u8> {
        let mut pixels = vec![0; (W * H * 4) as usize];
        self.texture.copy_texture_to_buffer(&mut pixels);
        pixels
    }
}

#[test]
fn each_frame_drawn_where_it_changed_equals_it_drawn_whole() {
    let instance = wgpu::Instance::default();
    let Ok(handle) = pollster::block_on(DeviceHandle::new_from_compatible_surface(
        instance, None, None, None,
    )) else {
        eprintln!("Skipping GPU damage test: no adapter/device available");
        return;
    };
    let font = font();
    let mut retained = Target::new(&handle);
    let mut oracle = Target::new(&handle);
    let mut frame = first();
    let (drawn, _) = retained.update(scene(&frame, &font), false);
    assert_eq!(drawn, W * H);
    for (step, change) in STEPS.iter().enumerate() {
        change(&mut frame);
        let (_, expected) = oracle.update(scene(&frame, &font), true);
        let (drawn, pixels) = retained.update(scene(&frame, &font), false);
        // Only a small part of the frame is drawn again, or the test would prove nothing
        assert!(
            drawn < W * H / 3,
            "step {step} drew {drawn} pixels, most of the frame"
        );
        assert_eq!(
            first_difference(&pixels, &expected),
            None,
            "step {step}, {drawn} pixels drawn"
        );
    }
}
