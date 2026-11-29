//! A frame drawn only where it differs from the last ([`RetainedImage`]) has the pixels of the
//! same frame drawn whole.

use std::sync::Arc;

use anyrender::damage::{PixelRect, RetainedImage};
use anyrender::{AntiAliasing, BoxShadowKind, Glyph, ImageRenderer, PaintScene, Scene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use kurbo::{Affine, Rect, RoundedRect, Stroke, Vec2};
use peniko::{Blob, Color, Fill, FontData, Mix};

const W: u32 = 320;
const H: u32 = 200;

/// What a frame shows; each field is changed by some step of [`STEPS`]
#[derive(Clone)]
struct Frame {
    /// Left edge of a box drawn under the text
    box_x: f64,
    box_color: Color,
    /// Glyph ids of the line of text
    text: Vec<u32>,
    /// How far the clipped list is scrolled
    scroll: f64,
    /// Whether the red square is drawn over the blue one, or under it
    red_on_top: bool,
    /// Opacity of the translucent panel
    panel_alpha: f32,
    /// Whether the caret is drawn
    caret: bool,
}

fn first() -> Frame {
    Frame {
        box_x: 20.0,
        box_color: Color::from_rgb8(0x30, 0x80, 0x30),
        text: vec![40, 41, 42, 43, 44],
        scroll: 0.0,
        red_on_top: false,
        panel_alpha: 0.5,
        caret: true,
    }
}

/// Each step changes a frame a little, as typing, scrolling or moving the mouse does
const STEPS: &[fn(&mut Frame)] = &[
    |f| f.box_x = 27.5,
    |f| f.box_color = Color::from_rgb8(0x80, 0x30, 0x30),
    |f| f.text[2] = 50,
    |f| f.text.push(45),
    |f| f.scroll = 13.0,
    |f| f.red_on_top = true,
    |f| f.panel_alpha = 0.8,
    |f| f.caret = false,
    |_| {},
    |f| f.caret = true,
    |f| f.text.truncate(2),
    |f| f.scroll = 40.5,
    |f| f.red_on_top = false,
];

fn font() -> FontData {
    static ROBOTO: &[u8] = include_bytes!("../../../assets/fonts/roboto/Roboto.ttf");
    FontData::new(Blob::new(Arc::new(ROBOTO)), 0)
}

fn scene(frame: &Frame, font: &FontData) -> Scene {
    let mut scene = Scene::new();
    let all = Rect::new(0.0, 0.0, W as f64, H as f64);
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        Color::WHITE,
        None,
        &all,
        AntiAliasing::Enabled,
    );
    let text_box = Rect::new(frame.box_x, 10.0, frame.box_x + 120.0, 40.0);
    // Its shadow reaches well past it
    scene.draw_box_shadow(
        Affine::IDENTITY,
        &text_box.into(),
        Vec2::new(2.0, 4.0),
        0.0,
        3.0,
        Color::from_rgba8(0, 0, 0, 0x80),
        BoxShadowKind::Outset,
    );
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        frame.box_color,
        None,
        &text_box,
        AntiAliasing::Enabled,
    );
    scene.draw_glyphs(
        font,
        18.0,
        true,
        &[],
        Default::default(),
        Fill::NonZero,
        Color::BLACK,
        1.0,
        Affine::translate((24.0, 32.0)),
        None,
        frame.text.iter().enumerate().map(|(i, &id)| Glyph {
            id,
            x: i as f32 * 11.0,
            y: 0.0,
        }),
        AntiAliasing::Enabled,
    );
    if frame.caret {
        let caret = Rect::new(150.0, 12.0, 151.5, 38.0);
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            Color::BLACK,
            None,
            &caret,
            AntiAliasing::Enabled,
        );
    }

    // A scrolled list, clipped to its box
    let list = Rect::new(10.0, 60.0, 150.0, 190.0);
    scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &list);
    for row in 0..12 {
        let y = 60.0 + row as f64 * 14.0 - frame.scroll;
        let shade = 0x40 + 0x10 * (row % 8) as u8;
        let item = RoundedRect::new(14.0, y + 2.0, 146.0, y + 12.0, 3.0);
        let color = Color::from_rgb8(shade, shade, 0xc0);
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            color,
            None,
            &item,
            AntiAliasing::Enabled,
        );
    }
    scene.pop_layer();
    let border = Stroke::new(1.0);
    scene.stroke(
        &border,
        Affine::IDENTITY,
        Color::BLACK,
        None,
        &list,
        AntiAliasing::Enabled,
    );

    // Two overlapping squares, whose order changes
    let red = (
        Rect::new(180.0, 60.0, 240.0, 120.0),
        Color::from_rgb8(0xe0, 0x20, 0x20),
    );
    let blue = (
        Rect::new(210.0, 90.0, 270.0, 150.0),
        Color::from_rgb8(0x20, 0x20, 0xe0),
    );
    let order = if frame.red_on_top {
        [blue, red]
    } else {
        [red, blue]
    };
    for (rect, color) in order {
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            color,
            None,
            &rect,
            AntiAliasing::Enabled,
        );
    }

    // A translucent panel over part of both
    let panel = Rect::new(230.0, 40.0, 310.0, 180.0);
    scene.push_layer(
        Fill::NonZero,
        Mix::Normal,
        frame.panel_alpha,
        Affine::IDENTITY,
        &panel,
        None,
        None,
    );
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        Color::from_rgb8(0xf0, 0xd0, 0x20),
        None,
        &panel,
        AntiAliasing::Enabled,
    );
    scene.pop_layer();
    scene
}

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

/// The first pixel where `a` and `b` differ
fn first_difference(a: &[u8], b: &[u8]) -> Option<(u32, u32, [u8; 4], [u8; 4])> {
    let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
    let i = a.iter().zip(b).position(|(a, b)| a != b)?;
    Some((i as u32 % W, i as u32 / W, a[i], b[i]))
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
