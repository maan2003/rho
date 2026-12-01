//! What the page's CSS says the editor looks like.

use blitz_dom::CopyStyleGetters as _;
use blitz_dom::node::ComputedStyles;
use parley_code_editor::Theme;
use peniko::Color;
use style::values::computed::font::{FontStyle, LineHeight};
use style::values::generics::color::GenericColorOrAuto as ColorOrAuto;
use style_traits::ToCss as _;

/// The selection, which is also how a `/` match shows: `design.search
/// match`, under the text's own colour.
const SELECTION: [f32; 3] = [0.35, 0.085, 85.0];

/// The letters of `gw`'s labels: `design.keys in motion` (rho-gui took
/// Zed's theme's).
const JUMP_LABEL: [f32; 3] = [0.82, 0.125, 185.0];

/// A `:token` the words name that acts: `design.marked`.
const MARKED: [f32; 3] = [0.72, 0.072, 185.0];

/// A `:token` nothing knows: `design.attention`.
const ATTENTION: [f32; 3] = [0.795, 0.145, 78.0];

/// A ghost after the caret, the rest of a completion: `design.quiet`, as
/// hints are.
const QUIET: [f32; 3] = [0.56, 0.012, 110.0];

/// How strongly the text's colour shades the caret's row, when it is
/// shaded: as faint as rho-gui's active line.
const CURRENT_LINE_ALPHA: f32 = 0.02;

/// The editor's font and colours, read off its element's computed style.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Look {
    pub font_family: String,
    pub font_size: f32,
    pub font_weight: f32,
    pub italic: bool,
    /// In logical pixels.
    pub line_height: f32,
    pub color: Color,
    pub caret: Color,
    /// The element's own background, which the letter under a block caret
    /// shows in.
    pub background: Color,
}

impl Default for Look {
    /// Until the first paint reads the page: the page's defaults.
    fn default() -> Self {
        Self {
            font_family: "sans-serif".to_owned(),
            font_size: 15.5,
            font_weight: 400.0,
            italic: false,
            line_height: 24.0,
            color: Color::WHITE,
            caret: Color::WHITE,
            background: Color::TRANSPARENT,
        }
    }
}

impl Look {
    pub fn of(styles: &ComputedStyles) -> Self {
        let font = styles.get_font();
        let font_size = font.font_size.computed_size().px();
        let line_height = match font.line_height {
            LineHeight::Normal => font_size * 1.2,
            LineHeight::Number(number) => font_size * number.0,
            LineHeight::Length(length) => length.0.px(),
        };
        let color = styles.clone_color();
        let caret = match &styles.get_inherited_ui().caret_color.0 {
            ColorOrAuto::Auto => color,
            ColorOrAuto::Color(caret) => caret.resolve_to_absolute(&color),
        };
        Self {
            font_family: font.font_family.to_css_string(),
            font_size,
            font_weight: font.font_weight.value(),
            italic: font.font_style != FontStyle::NORMAL,
            line_height,
            color: srgb(&color),
            caret: srgb(&caret),
            background: srgb(
                &styles
                    .get_background()
                    .background_color
                    .resolve_to_absolute(&color),
            ),
        }
    }

    /// With `current_line`, the caret's row is shaded in the text's colour.
    pub fn theme(&self, current_line: bool) -> Theme {
        let clear = Color::TRANSPARENT;
        Theme {
            background: clear,
            foreground: self.color,
            gutter_background: clear,
            gutter_foreground: clear,
            gutter_active_foreground: clear,
            current_line: match current_line {
                true => self.color.with_alpha(CURRENT_LINE_ALPHA),
                false => clear,
            },
            selection: oklch(SELECTION),
            caret: self.caret,
            caret_text: self.background,
        }
    }
}

fn srgb(color: &style::color::AbsoluteColor) -> Color {
    Color::new(
        *color
            .to_color_space(style::color::ColorSpace::Srgb)
            .raw_components(),
    )
}

/// The colour of `gw`'s labels.
pub(crate) fn jump_label() -> Color {
    oklch(JUMP_LABEL)
}

/// The colour of a ghost ([`crate::TextEditor::set_ghost`]).
pub(crate) fn ghost() -> Color {
    oklch(QUIET)
}

/// The colour of words marked with `ink` ([`crate::line_spans`]).
pub(crate) fn ink(ink: crate::Ink) -> Color {
    oklch(match ink {
        crate::Ink::Marked => MARKED,
        crate::Ink::Attention => ATTENTION,
    })
}

fn oklch([l, c, h]: [f32; 3]) -> Color {
    peniko::color::AlphaColor::<peniko::color::Oklch>::new([l, c, h, 1.0]).convert()
}
