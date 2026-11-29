//! Frames that differ a little from each other, for checking that a frame drawn only where it
//! differs from the last has the pixels of the same frame drawn whole. The CPU and GPU
//! renderers' damage tests share them.

use std::sync::Arc;

use anyrender::damage::PixelRect;
use anyrender::{AntiAliasing, BoxShadowKind, Glyph, PaintScene, Scene};
use kurbo::{Affine, Rect, RoundedRect, Stroke, Vec2};
use peniko::{Blob, Color, Fill, FontData, Mix};

pub const W: u32 = 320;
pub const H: u32 = 200;

/// What a frame shows; each field is changed by some step of [`STEPS`]
#[derive(Clone)]
pub struct Frame {
    /// Left edge of a box drawn under the text
    pub box_x: f64,
    pub box_color: Color,
    /// Glyph ids of the line of text
    pub text: Vec<u32>,
    /// How far the clipped list is scrolled
    pub scroll: f64,
    /// Whether the red square is drawn over the blue one, or under it
    pub red_on_top: bool,
    /// Opacity of the translucent panel
    pub panel_alpha: f32,
    /// Whether the caret is drawn
    pub caret: bool,
}

pub fn first() -> Frame {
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
pub const STEPS: &[fn(&mut Frame)] = &[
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

pub fn font() -> FontData {
    static ROBOTO: &[u8] = include_bytes!("../../../../assets/fonts/roboto/Roboto.ttf");
    FontData::new(Blob::new(Arc::new(ROBOTO)), 0)
}

pub fn scene(frame: &Frame, font: &FontData) -> Scene {
    let mut scene = Scene::new();
    let all = Rect::new(0.0, 0.0, W as f64, H as f64);
    // Translucent, so that a frame drawn over the last where it changed shows if the last is
    // not cleared there first
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        Color::from_rgba8(0xff, 0xff, 0xff, 0xc0),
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

pub fn area(rects: &[PixelRect]) -> u32 {
    rects.iter().map(|rect| rect.width() * rect.height()).sum()
}

/// The first pixel where `a` and `b` differ
pub fn first_difference(a: &[u8], b: &[u8]) -> Option<(u32, u32, [u8; 4], [u8; 4])> {
    let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
    let i = a.iter().zip(b).position(|(a, b)| a != b)?;
    Some((i as u32 % W, i as u32 / W, a[i], b[i]))
}
