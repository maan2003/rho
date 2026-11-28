//! The user's settings: `~/.config/rho-gui/settings.json`, the file
//! gui1 read, in its format (JSON with comments). rho-gui reads the
//! theme and the font from it and passes over the rest, which was the
//! editor's; a missing file is written as gui1 wrote it, and an existing
//! one is never rewritten.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use rho_gui_frame::Theme;
use serde::Deserialize;

/// What gui1 wrote for a user who had no settings.
const DEFAULT: &str = r#"// Rho GUI user settings. Values here override bundled defaults.
{
  "theme": "Rho OKSolar P3"
}
"#;

/// What the user chose; what they did not is rho's or the environment's.
#[derive(Debug, PartialEq)]
pub struct Settings {
    pub theme: Theme,
    pub font_family: Option<String>,
    pub font_weight: Option<f32>,
}

/// The keys of gui1's file that rho-gui reads.
#[derive(Deserialize)]
struct File {
    theme: Option<ThemeChoice>,
    buffer_font_family: Option<String>,
    buffer_font_weight: Option<f32>,
}

/// gui1 took a theme's name, or one for each appearance; rho is dark.
#[derive(Deserialize)]
#[serde(untagged)]
enum ThemeChoice {
    Name(String),
    ByAppearance { dark: String },
}

pub fn load() -> Result<Settings> {
    let path = path()?;
    let text = read_or_create(&path)?;
    parse(&text).with_context(|| format!("failed to load settings from {}", path.display()))
}

fn path() -> Result<PathBuf> {
    let config_dir = dirs::config_dir().context("config directory not available")?;
    Ok(config_dir.join("rho-gui").join("settings.json"))
}

fn read_or_create(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create settings directory {}", parent.display())
                })?;
            }
            std::fs::write(path, DEFAULT).with_context(|| {
                format!("failed to write default settings to {}", path.display())
            })?;
            Ok(DEFAULT.to_owned())
        }
        Err(error) => {
            Err(error).with_context(|| format!("failed to read settings from {}", path.display()))
        }
    }
}

fn parse(text: &str) -> Result<Settings> {
    let file: File = serde_json_lenient::from_str(text)?;
    let theme = match file.theme {
        None => Theme::OkSolarP3,
        Some(ThemeChoice::Name(name) | ThemeChoice::ByAppearance { dark: name }) => {
            Theme::named(&name).unwrap_or_else(|| {
                let names: Vec<_> = Theme::ALL.iter().map(|theme| theme.name()).collect();
                tracing::warn!(theme = name, known = ?names, "no such theme; drawing in Rho OKSolar P3");
                Theme::OkSolarP3
            })
        }
    };
    Ok(Settings {
        theme,
        font_family: file.buffer_font_family,
        font_weight: file.buffer_font_weight,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui1s_default_file_reads_as_rhos_defaults() {
        assert_eq!(
            parse(DEFAULT).unwrap(),
            Settings {
                theme: Theme::OkSolarP3,
                font_family: None,
                font_weight: None,
            }
        );
    }

    #[test]
    fn a_gui1_file_chooses_the_theme_and_the_font_and_keeps_its_editor_keys() {
        let file = r#"// mine
            {
              "theme": "Rho OLED",
              "buffer_font_family": "ABC Sans",
              "buffer_font_weight": 350,
              "ui_font_weight": 500,
              "vim": { "default_mode": "normal" }, // trailing comma next
            }"#;
        assert_eq!(
            parse(file).unwrap(),
            Settings {
                theme: Theme::Oled,
                font_family: Some("ABC Sans".into()),
                font_weight: Some(350.0),
            }
        );
        let by_appearance =
            r#"{ "theme": { "mode": "system", "light": "One Light", "dark": "Rho OLED" } }"#;
        assert_eq!(parse(by_appearance).unwrap().theme, Theme::Oled);
    }

    #[test]
    fn an_unknown_theme_draws_in_the_bundled_one_but_a_broken_file_is_an_error() {
        assert_eq!(
            parse(r#"{ "theme": "One Dark" }"#).unwrap().theme,
            Theme::OkSolarP3
        );
        assert!(parse(r#"{ "theme": "Rho OLED" "#).is_err());
        assert!(parse(r#"{ "buffer_font_weight": "heavy" }"#).is_err());
    }

    #[test]
    fn a_missing_file_is_written_once_and_an_existing_one_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rho-gui").join("settings.json");
        assert_eq!(read_or_create(&path).unwrap(), DEFAULT);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT);
        std::fs::write(&path, r#"{ "theme": "Rho OLED" }"#).unwrap();
        assert_eq!(read_or_create(&path).unwrap(), r#"{ "theme": "Rho OLED" }"#);
    }
}
