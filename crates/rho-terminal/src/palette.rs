//! The 256 colours a terminal names, from a theme's sixteen.
//!
//! Indexes 0–15 are the theme's ANSI colours. Above them xterm puts a
//! 6×6×6 colour cube and a 24-step gray ramp of fixed sRGB values; here
//! the cube keeps xterm's coordinates but spans the theme's bright corners,
//! and the ramp passes through the theme's black, bright black and bright
//! white, so a program's 256-colour output stays in the theme.

/// A colour as straight sRGB components in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: 1.0,
        }
    }
}

/// The theme's sixteen ANSI colours, in index order: black, red, green,
/// yellow, blue, magenta, cyan, white, then their bright forms.
pub type Ansi = [Rgba; 16];

/// The colour palette index `index` names.
pub fn indexed(index: u8, ansi: &Ansi) -> Rgba {
    match index {
        0..=15 => ansi[usize::from(index)],
        16..=231 => {
            let index = index - 16;
            let corners = [0, 9, 10, 11, 12, 13, 14, 15].map(|named| ansi[named]);
            cube_color(corners, index / 36, index / 6 % 6, index % 6)
        }
        232..=255 => {
            let t = f32::from(index - 232) / 23.0;
            grayscale_color(ansi[0], ansi[8], ansi[15], t)
        }
    }
}

fn cube_color(corners: [Rgba; 8], red: u8, green: u8, blue: u8) -> Rgba {
    let component = |value: u8| {
        if value == 0 {
            0.0
        } else {
            f32::from(value * 40 + 55) / 255.0
        }
    };
    let red = component(red);
    let green = component(green);
    let blue = component(blue);
    let black_red = mix(corners[0], corners[1], red);
    let green_yellow = mix(corners[2], corners[3], red);
    let blue_magenta = mix(corners[4], corners[5], red);
    let cyan_white = mix(corners[6], corners[7], red);
    let dark = mix(black_red, green_yellow, green);
    let light = mix(blue_magenta, cyan_white, green);
    mix(dark, light, blue)
}

fn mix(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    Rgba {
        r: from.r + (to.r - from.r) * amount,
        g: from.g + (to.g - from.g) * amount,
        b: from.b + (to.b - from.b) * amount,
        a: from.a + (to.a - from.a) * amount,
    }
}

fn grayscale_color(black: Rgba, gray: Rgba, white: Rgba, amount: f32) -> Rgba {
    if amount <= 0.5 {
        mix(black, gray, amount * 2.0)
    } else {
        mix(gray, white, (amount - 0.5) * 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(r: f32, g: f32, b: f32) -> Rgba {
        Rgba { r, g, b, a: 1.0 }
    }

    fn assert_rgba_eq(actual: Rgba, expected: Rgba) {
        assert!((actual.r - expected.r).abs() < f32::EPSILON);
        assert!((actual.g - expected.g).abs() < f32::EPSILON);
        assert!((actual.b - expected.b).abs() < f32::EPSILON);
        assert!((actual.a - expected.a).abs() < f32::EPSILON);
    }

    #[test]
    fn extended_cube_uses_themed_color_corners() {
        let corners = [
            rgba(0.0, 0.0, 0.0),
            rgba(1.0, 0.0, 0.0),
            rgba(0.0, 1.0, 0.0),
            rgba(1.0, 1.0, 0.0),
            rgba(0.0, 0.0, 1.0),
            rgba(1.0, 0.0, 1.0),
            rgba(0.0, 1.0, 1.0),
            rgba(1.0, 1.0, 1.0),
        ];
        assert_rgba_eq(cube_color(corners, 0, 0, 0), corners[0]);
        assert_rgba_eq(cube_color(corners, 5, 0, 0), corners[1]);
        assert_rgba_eq(cube_color(corners, 0, 5, 0), corners[2]);
        assert_rgba_eq(cube_color(corners, 5, 5, 5), corners[7]);

        let level = 95.0 / 255.0;
        assert_rgba_eq(cube_color(corners, 1, 0, 0), rgba(level, 0.0, 0.0));
    }

    #[test]
    fn extended_grayscale_passes_through_theme_anchors() {
        let black = rgba(0.1, 0.2, 0.3);
        let gray = rgba(0.4, 0.5, 0.6);
        let white = rgba(0.7, 0.8, 0.9);
        assert_rgba_eq(grayscale_color(black, gray, white, 0.0), black);
        assert_rgba_eq(grayscale_color(black, gray, white, 0.5), gray);
        assert_rgba_eq(grayscale_color(black, gray, white, 1.0), white);
    }

    /// The cube's corners are the bright colours, not the plain ones, and
    /// the ramp's middle is bright black: an index that picked the wrong
    /// entry of the sixteen would land elsewhere.
    #[test]
    fn indexes_above_fifteen_read_the_bright_corners_and_the_gray_anchors() {
        let mut ansi = [rgba(0.0, 0.0, 0.0); 16];
        for (index, colour) in ansi.iter_mut().enumerate() {
            *colour = rgba(index as f32 / 16.0, 0.0, 0.0);
        }
        // 16 + 36*5: full red, no green or blue: bright red (9).
        assert_rgba_eq(indexed(16 + 36 * 5, &ansi), ansi[9]);
        // 231: the last of the cube: bright white (15).
        assert_rgba_eq(indexed(231, &ansi), ansi[15]);
        assert_rgba_eq(indexed(232, &ansi), ansi[0]);
        assert_rgba_eq(indexed(255, &ansi), ansi[15]);
        assert_rgba_eq(indexed(4, &ansi), ansi[4]);
    }
}
