//! The terminal's colours, read from rho's theme (`Rho OKSolar P3`, in
//! the format rho-gui read it in).

use std::sync::OnceLock;

use peniko::Color;
use rho_terminal::palette::{self, Ansi, Rgba};
use rho_terminal::protocol::TermColor;

/// The theme the terminal colours are read from.
const THEME: &str = include_str!("../assets/themes/rho-oksolar-p3/rho-oksolar-p3.json");

/// What a terminal is painted with.
#[derive(Clone, Debug)]
pub struct TerminalColors {
    pub foreground: Color,
    pub background: Color,
    ansi: Ansi,
}

const ANSI_KEYS: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright_black",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_white",
];

impl TerminalColors {
    /// The bundled theme's. It is rho's own file, so a colour missing from
    /// it or one that does not parse is a bug in the build.
    pub fn bundled() -> &'static Self {
        static COLORS: OnceLock<TerminalColors> = OnceLock::new();
        COLORS.get_or_init(|| {
            Self::from_theme(THEME).expect("the bundled theme names its terminal colours")
        })
    }

    fn from_theme(json: &str) -> anyhow::Result<Self> {
        let theme: serde_json::Value = serde_json::from_str(json)?;
        let style = &theme["themes"][0]["style"];
        let color = |key: &str| -> anyhow::Result<Color> {
            let text = style[key]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("the theme has no {key}"))?;
            let parsed = color::parse_color(text)
                .map_err(|error| anyhow::anyhow!("{key} {text:?}: {error}"))?;
            Ok(parsed.to_alpha_color::<color::Srgb>())
        };
        let mut ansi = [Rgba::rgb(0, 0, 0); 16];
        for (slot, name) in ansi.iter_mut().zip(ANSI_KEYS) {
            *slot = to_rgba(color(&format!("terminal.ansi.{name}"))?);
        }
        Ok(Self {
            foreground: color("terminal.foreground")?,
            background: color("terminal.background")?,
            ansi,
        })
    }

    /// A cell's foreground.
    pub fn fg(&self, color: TermColor) -> Color {
        match color {
            TermColor::Foreground => self.foreground,
            TermColor::Background => self.background,
            TermColor::Indexed(index) => to_color(palette::indexed(index, &self.ansi)),
            TermColor::Rgb(r, g, b) => Color::from_rgb8(r, g, b),
        }
    }

    /// A cell's background; `None` for the default, which the surface
    /// already paints.
    pub fn bg(&self, color: TermColor) -> Option<Color> {
        match color {
            TermColor::Background => None,
            other => Some(self.fg(other)),
        }
    }
}

/// Out-of-gamut P3 colours clamp to sRGB, as gpui's do.
fn to_rgba(color: Color) -> Rgba {
    let [r, g, b, a] = color.components;
    Rgba {
        r: r.clamp(0.0, 1.0),
        g: g.clamp(0.0, 1.0),
        b: b.clamp(0.0, 1.0),
        a,
    }
}

fn to_color(rgba: Rgba) -> Color {
    Color::new([rgba.r, rgba.g, rgba.b, rgba.a])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_theme_names_every_terminal_colour() {
        let colors = TerminalColors::bundled();
        // oklch(23.0% 0.018 150), the reading surface: a dark green-gray.
        let [r, g, b, _] = colors.background.components;
        assert!(
            r < 0.15 && g < 0.2 && b < 0.15 && g > r,
            "{:?}",
            colors.background
        );
        // Red is red, not another of the sixteen.
        let [r, g, b, _] = colors.fg(TermColor::Indexed(1)).components;
        assert!(r > g && r > b, "red {r} {g} {b}");
        let [r, g, b, _] = colors.fg(TermColor::Indexed(12)).components;
        assert!(b > r && b > g, "bright blue {r} {g} {b}");
        assert_eq!(colors.bg(TermColor::Background), None);
        assert_eq!(
            colors.bg(TermColor::Rgb(255, 0, 0)),
            Some(Color::from_rgb8(255, 0, 0))
        );
    }
}
