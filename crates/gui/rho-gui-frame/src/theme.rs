//! The themes the window is drawn in. A theme is the colours of the
//! design tokens (`product/design.md`), as CSS custom properties; the
//! sizes are every theme's. A screen styles itself with `var(--quiet)`
//! and the rest, and an island (rho-gui-content) and the terminal start
//! from the same tokens, so they have one home.

/// A theme the user can choose, in settings, by its [`name`](Self::name).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    /// The bundled one.
    OkSolarP3,
    /// True black, for an OLED display.
    Oled,
}

impl Theme {
    pub const ALL: [Theme; 2] = [Theme::OkSolarP3, Theme::Oled];

    /// What settings call it; the names gui1 gave them.
    pub fn name(self) -> &'static str {
        match self {
            Theme::OkSolarP3 => "Rho OKSolar P3",
            Theme::Oled => "Rho OLED",
        }
    }

    pub fn named(name: &str) -> Option<Theme> {
        Self::ALL.into_iter().find(|theme| theme.name() == name)
    }

    /// The tokens, as a style sheet.
    pub fn tokens(self) -> &'static str {
        match self {
            Theme::OkSolarP3 => concat!(
                include_str!("tokens.css"),
                include_str!("themes/rho-oksolar-p3.css")
            ),
            Theme::Oled => concat!(
                include_str!("tokens.css"),
                include_str!("themes/rho-oled.css")
            ),
        }
    }

    /// The value of the token `--{name}`, for what paints without CSS.
    pub fn token(self, name: &str) -> Option<&'static str> {
        let tokens = self.tokens();
        let start = tokens.find(&format!("--{name}:"))? + name.len() + 3;
        let value = &tokens[start..];
        Some(value[..value.find(';')?].trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_gives_every_token_a_value() {
        let names = |theme: Theme| -> Vec<&str> {
            theme
                .tokens()
                .split("--")
                .skip(1)
                .filter_map(|declaration| declaration.split_once(':'))
                .map(|(name, _)| name)
                .collect()
        };
        let bundled = names(Theme::OkSolarP3);
        assert!(bundled.contains(&"reading-surface") && bundled.contains(&"row"));
        for theme in Theme::ALL {
            assert_eq!(names(theme), bundled, "{theme:?} names other tokens");
            assert_eq!(Theme::named(theme.name()), Some(theme));
        }
    }

    #[test]
    fn a_token_is_read_whole_and_not_by_its_prefix() {
        let theme = Theme::Oled;
        assert_eq!(theme.token("reading-surface"), Some("#000000"));
        // `--marked` comes before `--marked-bar`, and `--terminal-red`
        // before `--terminal-bright-red`.
        assert_eq!(theme.token("marked-bar"), Some("#777347"));
        assert_eq!(theme.token("marked"), Some("#aaa45c"));
        assert_eq!(theme.token("terminal-bright-red"), Some("#c0847c"));
        assert_eq!(theme.token("row"), Some("24px"));
        assert_eq!(theme.token("mark"), None);
        assert_eq!(
            Theme::OkSolarP3.token("terminal-red"),
            Some("oklch(64.0% 0.135 25)")
        );
    }
}
