//! The terminal's colours, read from the theme's tokens
//! (`--terminal-red` and the rest; [`rho_gui_frame::Theme`]).

use std::sync::OnceLock;

use peniko::Color;
use rho_gui_frame::Theme;
use rho_terminal::palette::{self, Ansi, Rgba};
use rho_terminal::protocol::TermColor;

/// What a terminal is painted with.
#[derive(Clone, Debug)]
pub struct TerminalColors {
    pub foreground: Color,
    pub background: Color,
    ansi: Ansi,
}

const ANSI_NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright-black",
    "bright-red",
    "bright-green",
    "bright-yellow",
    "bright-blue",
    "bright-magenta",
    "bright-cyan",
    "bright-white",
];

impl TerminalColors {
    /// `theme`'s. The themes are rho's own, so a colour missing from one
    /// or one that does not parse is a bug in the build.
    pub fn of(theme: Theme) -> &'static Self {
        static OK_SOLAR_P3: OnceLock<TerminalColors> = OnceLock::new();
        static OLED: OnceLock<TerminalColors> = OnceLock::new();
        let colors = match theme {
            Theme::OkSolarP3 => &OK_SOLAR_P3,
            Theme::Oled => &OLED,
        };
        colors.get_or_init(|| {
            Self::from_theme(theme).expect("every theme names its terminal colours")
        })
    }

    fn from_theme(theme: Theme) -> anyhow::Result<Self> {
        let color = |name: &str| -> anyhow::Result<Color> {
            let text = theme
                .token(&format!("terminal-{name}"))
                .ok_or_else(|| anyhow::anyhow!("{theme:?} has no --terminal-{name}"))?;
            let parsed = color::parse_color(text)
                .map_err(|error| anyhow::anyhow!("--terminal-{name} {text:?}: {error}"))?;
            Ok(parsed.to_alpha_color::<color::Srgb>())
        };
        let mut ansi = [Rgba::rgb(0, 0, 0); 16];
        for (slot, name) in ansi.iter_mut().zip(ANSI_NAMES) {
            *slot = to_rgba(color(name)?);
        }
        Ok(Self {
            foreground: color("foreground")?,
            background: color("background")?,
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
        let colors = TerminalColors::of(Theme::OkSolarP3);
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

    #[test]
    fn each_theme_paints_the_terminal_in_its_own_colours() {
        for theme in Theme::ALL {
            TerminalColors::of(theme);
        }
        let oled = TerminalColors::of(Theme::Oled);
        assert_eq!(oled.background, Color::from_rgb8(0, 0, 0));
        // #c0847c, OLED's bright red, not OKSolar's.
        assert_eq!(
            oled.fg(TermColor::Indexed(9)).to_rgba8().to_u8_array(),
            [0xc0, 0x84, 0x7c, 0xff]
        );
        assert_ne!(
            TerminalColors::of(Theme::OkSolarP3)
                .fg(TermColor::Indexed(9))
                .to_rgba8(),
            oled.fg(TermColor::Indexed(9)).to_rgba8()
        );
    }
}
