use anyrender::damage::{FrameDiff, PixelRect};
use kurbo::Affine;
use peniko::Color;
use vello_common::geometry::RectU16;
use vello_common::tile::Tile;
use vello_gpu::{ClearSettings, RenderOptions, TargetInit};

use crate::VelloGpuScenePainter;

/// Paints the frame `diff` took last where it differs from the frame the target holds,
/// `damage`, which is not empty, and returns the options to render it with. What is painted is the rect around all
/// of `damage`, in whole tiles: the painter's scene is made that rect's size and placed there,
/// so what lies outside is never drawn, and only that rect is cleared. Damage of the whole `frame` clears
/// the whole target. `cleared` holds the rect the options clear.
pub fn paint_damage<'c>(
    diff: &FrameDiff,
    damage: &[PixelRect],
    frame: PixelRect,
    painter: &mut VelloGpuScenePainter<'_>,
    cleared: &'c mut [RectU16; 1],
) -> RenderOptions<'c> {
    let first = *damage.first().expect("a frame that differs somewhere");
    let bounds = damage.iter().fold(first, |bounds, rect| bounds.union(rect));
    // A scene draws whole tiles, so it is made whole tiles in size, and what it draws past
    // `bounds` is cleared too
    let tiles = |length: u32, tile: u16| length.next_multiple_of(u32::from(tile));
    let (width, height) = (
        tiles(bounds.width(), Tile::WIDTH),
        tiles(bounds.height(), Tile::HEIGHT),
    );
    let bounds = PixelRect {
        x1: (bounds.x0 + width).min(frame.x1),
        y1: (bounds.y0 + height).min(frame.y1),
        ..bounds
    };
    (painter.scene).reset_and_resize(width as u16, height as u16);
    let (x, y) = (bounds.x0 as i32, bounds.y0 as i32);
    let place = Affine::translate((-f64::from(x), -f64::from(y)));
    diff.replay(&[bounds], place, painter);
    let mut options = RenderOptions::default();
    options.offset = (x, y);
    if bounds != frame {
        cleared[0] = RectU16::new(
            bounds.x0 as u16,
            bounds.y0 as u16,
            bounds.x1 as u16,
            bounds.y1 as u16,
        );
        options.target_init = TargetInit::Clear(ClearSettings::Rects {
            color: Color::TRANSPARENT,
            rects: cleared,
        });
    }
    options
}
