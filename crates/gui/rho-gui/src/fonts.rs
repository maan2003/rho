//! The user's font: `RHO_GUI_FONT_FAMILY`
//! and `RHO_GUI_FONT_WEIGHT` choose it, `RHO_GUI_FONTS` names a directory
//! of `.ttf` and `.otf` files licensed to the user, and rho's own Rho Font
//! (and Noto Color Emoji) are bundled so a window reads the same on a
//! machine with nothing installed. The system's fonts are there too.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use blitz_dom::FontContext;
use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};
use rho_gui_frame::Font;

/// rho's own family, which the user's falls back to.
const RHO_FONT: &str = "Rho Font";

const BUNDLED: [&[u8]; 3] = [
    include_bytes!("../assets/fonts/rho-font/RhoFont-Regular.ttf"),
    include_bytes!("../assets/fonts/rho-font/RhoFont-Italic.ttf"),
    include_bytes!("../assets/fonts/noto-color-emoji/NotoColorEmoji.ttf"),
];

/// The fonts the document can use, and the one it is set in.
pub fn load() -> Result<(FontContext, Font)> {
    let mut ctx = FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: true,
        }),
    };
    // rho's own, and a terminal's face, which its copy in `NOR` is set in.
    for font in BUNDLED.into_iter().chain(rho_gui_raw::TERMINAL_FONTS) {
        ctx.collection
            .register_fonts(Blob::new(Arc::new(font.to_vec()) as _), None);
    }
    if let Some(dir) = std::env::var_os("RHO_GUI_FONTS") {
        let entries =
            std::fs::read_dir(&dir).with_context(|| format!("reading RHO_GUI_FONTS {dir:?}"))?;
        for entry in entries {
            let path = entry?.path();
            if path
                .extension()
                .is_some_and(|ext| ext == "ttf" || ext == "otf")
            {
                let data = std::fs::read(&path)
                    .with_context(|| format!("loading font at path {path:?}"))?;
                ctx.collection
                    .register_fonts(Blob::new(Arc::new(data) as _), None);
            }
        }
    }
    let font = chosen(
        std::env::var("RHO_GUI_FONT_FAMILY").ok(),
        std::env::var("RHO_GUI_FONT_WEIGHT").ok(),
    );
    Ok((ctx, font))
}

/// The family and weight the environment chose, rho's where it did not.
fn chosen(family: Option<String>, weight: Option<String>) -> Font {
    Font {
        family: family
            .filter(|family| !family.trim().is_empty())
            .unwrap_or_else(|| RHO_FONT.to_owned()),
        weight: weight
            .and_then(|weight| weight.trim().parse::<f32>().ok())
            .map_or(400, |weight| weight.round().clamp(1.0, 1000.0) as u16),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_chooses_the_font_and_rho_fills_in() {
        assert_eq!(
            chosen(Some("ABC Sans".into()), Some("300".into())),
            Font {
                family: "ABC Sans".into(),
                weight: 300
            }
        );
        // A weight may be written with a fraction.
        assert_eq!(chosen(None, Some("350.0".into())).weight, 350);
        assert_eq!(
            chosen(Some(" ".into()), Some("heavy".into())),
            Font {
                family: RHO_FONT.into(),
                weight: 400
            }
        );
    }
}
