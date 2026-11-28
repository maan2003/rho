//! Drawing on a desktop (`agents.Desktop`, draw on desktop): the picture
//! held still, red lines dragged on it, and the picture with its lines
//! burnt in, to copy.

/// The lines' red, RGBA.
pub const RED: [u8; 4] = [0xff, 0x40, 0x50, 0xff];

/// A picture held still to draw on, and what is drawn.
pub struct Drawing {
    pub frozen: peniko::ImageData,
    /// Each line, in the picture's pixels.
    pub strokes: Vec<Vec<(u32, u32)>>,
    /// The pointer is down, drawing the last line.
    pub pen_down: bool,
    /// The picture went to the clipboard.
    pub copied: bool,
}

impl Drawing {
    pub fn new(frozen: peniko::ImageData) -> Self {
        Self {
            frozen,
            strokes: Vec::new(),
            pen_down: false,
            copied: false,
        }
    }

    pub fn pen_down(&mut self, at: (u32, u32)) {
        self.strokes.push(vec![at]);
        self.pen_down = true;
    }

    /// The pointer moved to `at`; true when that drew.
    pub fn pen_to(&mut self, at: (u32, u32)) -> bool {
        if !self.pen_down {
            return false;
        }
        match self.strokes.last_mut() {
            Some(stroke) if stroke.last() != Some(&at) => {
                stroke.push(at);
                true
            }
            _ => false,
        }
    }

    pub fn undo(&mut self) {
        self.strokes.pop();
    }

    /// The picture with its lines burnt in, RGBA.
    pub fn burnt(&self) -> Vec<u8> {
        let mut pixels = self.frozen.data.data().to_vec();
        let size = (self.frozen.width as usize, self.frozen.height as usize);
        for stroke in &self.strokes {
            if let Some(&point) = stroke.first() {
                draw_line(&mut pixels, size, point, point);
            }
            for pair in stroke.windows(2) {
                draw_line(&mut pixels, size, pair[0], pair[1]);
            }
        }
        pixels
    }
}

/// RGBA `pixels` of `size` as a PNG.
pub fn png(pixels: &[u8], size: (u32, u32)) -> anyhow::Result<Vec<u8>> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, size.0, size.1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(pixels)?;
    Ok(png)
}

/// Burns a line two pixels either side of its middle into RGBA `pixels`,
/// clipped at the picture's edges.
pub fn draw_line(pixels: &mut [u8], size: (usize, usize), from: (u32, u32), to: (u32, u32)) {
    let (mut x, mut y) = (from.0 as i32, from.1 as i32);
    let (end_x, end_y) = (to.0 as i32, to.1 as i32);
    let dx = (end_x - x).abs();
    let dy = -(end_y - y).abs();
    let sx = if x < end_x { 1 } else { -1 };
    let sy = if y < end_y { 1 } else { -1 };
    let mut error = dx + dy;
    loop {
        for oy in -2..=2 {
            for ox in -2..=2 {
                if ox * ox + oy * oy > 4 {
                    continue;
                }
                let (px, py) = (x + ox, y + oy);
                if px >= 0 && py >= 0 && (px as usize) < size.0 && (py as usize) < size.1 {
                    let i = (py as usize * size.0 + px as usize) * 4;
                    pixels[i..i + 4].copy_from_slice(&RED);
                }
            }
        }
        if x == end_x && y == end_y {
            break;
        }
        let twice = 2 * error;
        if twice >= dy {
            error += dy;
            x += sx;
        }
        if twice <= dx {
            error += dx;
            y += sy;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stroke_keeps_channels_and_clips_at_image_edges() {
        let mut pixels = vec![7; 13 * 9 * 4];
        draw_line(&mut pixels, (13, 9), (0, 1), (11, 7));
        assert_eq!(&pixels[4 * 13..4 * 13 + 4], &RED);
        assert_eq!(&pixels[(7 * 13 + 11) * 4..(7 * 13 + 12) * 4], &RED);
        assert_eq!(&pixels[(8 * 13) * 4..(8 * 13 + 1) * 4], &[7; 4]);
    }

    /// Undo takes back the last line only, and the burnt picture keeps
    /// the one before it; the frozen picture itself is never drawn on.
    #[test]
    fn undo_takes_back_the_last_line() {
        let frozen = peniko::ImageData {
            data: peniko::Blob::new(std::sync::Arc::new(vec![7u8; 20 * 10 * 4])),
            format: peniko::ImageFormat::Rgba8,
            alpha_type: peniko::ImageAlphaType::AlphaPremultiplied,
            width: 20,
            height: 10,
        };
        let mut drawing = Drawing::new(frozen.clone());
        drawing.pen_down((2, 2));
        assert!(drawing.pen_to((3, 2)));
        assert!(!drawing.pen_to((3, 2)), "no move, no line");
        drawing.pen_down = false;
        assert!(!drawing.pen_to((9, 9)), "the pen is up");
        drawing.pen_down((15, 7));
        drawing.undo();
        let burnt = drawing.burnt();
        let at = |x: usize, y: usize| &burnt[(y * 20 + x) * 4..(y * 20 + x) * 4 + 4];
        assert_eq!(at(2, 2), &RED);
        assert_eq!(at(15, 7), &[7; 4]);
        assert_eq!(frozen.data.data()[(2 * 20 + 2) * 4], 7);
    }

    /// The copied picture reads back as the same pixels, red where drawn.
    #[test]
    fn the_png_holds_the_burnt_picture() {
        let mut pixels = vec![7u8; 6 * 3 * 4];
        pixels[(2 * 6 + 5) * 4..(2 * 6 + 5) * 4 + 4].copy_from_slice(&RED);
        let png = png(&pixels, (6, 3)).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut back = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut back).unwrap();
        assert_eq!((info.width, info.height), (6, 3));
        assert_eq!(&back[..info.buffer_size()], &pixels[..]);
    }
}
