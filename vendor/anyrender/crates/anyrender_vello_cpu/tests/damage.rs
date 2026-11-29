//! A frame drawn only where it differs from the last ([`RetainedImage`]) has the pixels of the
//! same frame drawn whole.

mod frames;

use anyrender::damage::{PixelRect, RetainedImage};
use anyrender::{ImageRenderer, Scene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use frames::{H, STEPS, W, first, first_difference, font, scene};
use kurbo::Affine;

fn renderer() -> VelloCpuImageRenderer {
    let mut renderer = VelloCpuImageRenderer::new(W, H);
    renderer.set_glyph_caching(true);
    renderer
}

/// `scene` drawn whole by a renderer of its own
fn whole(scene: &Scene, renderer: &mut VelloCpuImageRenderer) -> Vec<u8> {
    let mut pixels = vec![0; (W * H * 4) as usize];
    renderer.render(
        |painter| scene.replay(painter, Affine::IDENTITY),
        &mut pixels,
    );
    renderer.reset();
    pixels
}

fn area(rects: &[PixelRect]) -> u32 {
    rects.iter().map(|rect| rect.width() * rect.height()).sum()
}

#[test]
fn each_frame_drawn_where_it_changed_equals_it_drawn_whole() {
    let font = font();
    let mut retained = RetainedImage::new(renderer());
    let mut oracle = renderer();
    let mut frame = first();
    let damage = retained.update(scene(&frame, &font), W, H);
    assert_eq!(damage, vec![PixelRect::frame(W, H)]);
    for (step, change) in STEPS.iter().enumerate() {
        change(&mut frame);
        let scene = scene(&frame, &font);
        let expected = whole(&scene, &mut oracle);
        let damage = retained.update(scene, W, H);
        // Only a small part of the frame is drawn again, or the test would prove nothing
        assert!(
            area(&damage) < W * H / 3,
            "step {step} drew {damage:?}, most of the frame"
        );
        assert_eq!(
            first_difference(retained.pixels(), &expected),
            None,
            "step {step}, damage {damage:?}"
        );
    }
}

#[test]
fn an_unchanged_frame_has_no_damage_and_a_hidden_caret_only_where_it_was() {
    let font = font();
    let mut retained = RetainedImage::new(renderer());
    let mut frame = first();
    retained.update(scene(&frame, &font), W, H);
    assert_eq!(retained.update(scene(&frame, &font), W, H), vec![]);

    frame.caret = false;
    let damage = retained.update(scene(&frame, &font), W, H);
    // The caret is 1.5 × 26 px at (150, 12), widened by a pixel each way
    assert_eq!(
        damage,
        vec![PixelRect {
            x0: 149,
            y0: 11,
            x1: 153,
            y1: 39
        }]
    );
}

#[test]
fn a_frame_of_another_size_is_drawn_whole() {
    let font = font();
    let mut retained = RetainedImage::new(renderer());
    let frame = first();
    retained.update(scene(&frame, &font), W, H);
    let damage = retained.update(scene(&frame, &font), W - 20, H);
    assert_eq!(damage, vec![PixelRect::frame(W - 20, H)]);
    assert_eq!(retained.pixels().len(), ((W - 20) * H * 4) as usize);
}
