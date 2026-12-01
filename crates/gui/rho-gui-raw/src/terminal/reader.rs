//! A terminal in `NOR` (`agents.Terminal`): a read-only copy of its
//! screen and scrollback in the window's editor, in the terminal's
//! colours, where the Helix moves, `/` search and `y` work as on any
//! editor screen. It is made as the user escapes, from where they were
//! looking, and made again as the terminal goes on, the selections on the
//! lines they were on ([`Layout::carry`]).

use rho_gui_editor::{Rope, SpanStyle, StyledSpan};
use rho_terminal::protocol::{TermCellFlags, WireScreen};
use rho_terminal::reading::{CellPaint, Reading};

use crate::theme::TerminalColors;

/// The copy of a screen, made away from the window's thread: it is the
/// whole scrollback.
pub(crate) struct ReaderCopy {
    pub text: Rope,
    /// Where the caret starts: the line that was at the top of the view.
    pub at: usize,
    /// The terminal's colours over the copy, line by line.
    pub lines: Vec<Vec<StyledSpan>>,
    pub layout: Layout,
}

impl ReaderCopy {
    /// Of `screen` as seen scrolled `offset` lines up.
    pub(crate) fn of(screen: &WireScreen, offset: usize, colors: &TerminalColors) -> Self {
        let reading = rho_terminal::reading::reading(screen, offset);
        let lines = painted_lines(&reading, colors);
        Self {
            at: line_start(&reading.text, reading.row),
            text: Rope::from(reading.text.as_str()),
            lines,
            layout: Layout {
                screen: reading.screen,
                gone: screen.appended - screen.scrollback.len() as u64,
                text: reading.text,
            },
        }
    }
}

/// Which lines of a copy are history and which the live screen, kept
/// with the copy in view so that the next copy shows the same lines
/// selected.
pub(crate) struct Layout {
    text: String,
    /// The first line of the live screen.
    screen: usize,
    /// The lines of history the terminal had let go of before the copy's
    /// first, as the host trims it.
    gone: u64,
}

impl Layout {
    /// Where byte `at` of this copy is in the `newer` copy, at the same
    /// column. On a line of history, it is the same line, history arriving
    /// after it or its oldest lines let go; on the live screen, it is as
    /// many lines up from the end, where the program's output goes on.
    pub(crate) fn carry(&self, at: usize, newer: &Layout) -> usize {
        let at = at.min(self.text.len());
        let line_at = self.text[..at].rfind('\n').map_or(0, |at| at + 1);
        let line = self.text[..line_at].matches('\n').count();
        let column = self.text[line_at..at].chars().count();
        let last = self.text.matches('\n').count();
        let newer_last = newer.text.matches('\n').count();
        let line = match line >= self.screen {
            true => newer_last.saturating_sub(last - line),
            false => {
                let let_go = newer.gone.saturating_sub(self.gone);
                line.saturating_sub(usize::try_from(let_go).unwrap_or(usize::MAX))
            }
        };
        let start = line_start(&newer.text, line.min(newer_last));
        let end = newer.text[start..]
            .find('\n')
            .map_or(newer.text.len(), |end| start + end);
        newer.text[start..end]
            .char_indices()
            .nth(column)
            .map_or(end, |(at, _)| start + at)
    }
}

/// Where each paint of `reading` runs, as spans within its lines. Runs
/// in the default colours are left to the editor's own.
fn painted_lines(reading: &Reading, colors: &TerminalColors) -> Vec<Vec<StyledSpan>> {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(reading.text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let mut lines = vec![Vec::new(); starts.len()];
    for (paint, ranges) in &reading.runs {
        let Some(style) = span_style(*paint, colors) else {
            continue;
        };
        for range in ranges {
            // A run never crosses a line: a row is one line, or part of
            // one when it wrapped.
            let line = starts.partition_point(|&start| start <= range.start) - 1;
            let start = starts[line];
            lines[line].push(StyledSpan {
                range: range.start - start..range.end - start,
                style,
            });
        }
    }
    for line in &mut lines {
        line.sort_by_key(|span| span.range.start);
    }
    lines
}

/// How a run paints in the editor, as the grid paints it: its colours
/// (swapped when inverse, the text faded when dim, hidden as its
/// background), bold, italic, underline and strikeout. `None` for the
/// default look.
fn span_style(paint: CellPaint, colors: &TerminalColors) -> Option<SpanStyle> {
    let mut fg = colors.fg(paint.fg);
    let mut bg = colors.bg(paint.bg);
    if paint.flags & TermCellFlags::INVERSE != 0 {
        let old = fg;
        fg = bg.unwrap_or(colors.background);
        bg = Some(old);
    }
    if paint.flags & TermCellFlags::DIM != 0 {
        fg = fg.multiply_alpha(0.7);
    }
    if paint.flags & TermCellFlags::HIDDEN != 0 {
        fg = bg.unwrap_or(colors.background);
    }
    let style = SpanStyle {
        foreground: (fg != colors.foreground).then_some(fg),
        background: bg,
        bold: paint.flags & TermCellFlags::BOLD != 0,
        italic: paint.flags & TermCellFlags::ITALIC != 0,
        underline: paint.flags & TermCellFlags::UNDERLINE != 0,
        strikethrough: paint.flags & TermCellFlags::STRIKEOUT != 0,
    };
    (style != SpanStyle::default()).then_some(style)
}

/// Where the caret starts: at the start of line `row`.
fn line_start(text: &str, row: usize) -> usize {
    match row {
        0 => 0,
        row => text
            .match_indices('\n')
            .nth(row - 1)
            .map_or(text.len(), |(at, _)| at + 1),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rho_terminal::protocol::TermColor;

    use super::*;

    fn paint(fg: TermColor, flags: u16) -> CellPaint {
        CellPaint {
            fg,
            bg: TermColor::Background,
            flags,
        }
    }

    #[test]
    fn a_run_is_painted_where_it_is_in_its_own_line() {
        let red = paint(TermColor::Indexed(1), 0);
        let bold = paint(TermColor::Foreground, TermCellFlags::BOLD);
        let reading = Reading {
            text: "ab\ncdef\ng".into(),
            row: 1,
            screen: 2,
            runs: HashMap::from([
                (red, vec![1..2, 5..7]),
                (bold, std::iter::once(8..9).collect()),
                (
                    paint(TermColor::Foreground, 0),
                    std::iter::once(0..1).collect(),
                ),
            ]),
        };
        let colors = TerminalColors::of(rho_gui_frame::Theme::OkSolarP3);
        let lines = painted_lines(&reading, colors);
        let ranges =
            |line: usize| -> Vec<_> { lines[line].iter().map(|span| span.range.clone()).collect() };
        // "b" in the first line, "ef" in the second at 2..4, "g" bold.
        assert_eq!(ranges(0), vec![1..2]);
        assert_eq!(ranges(1), vec![2..4]);
        assert_eq!(ranges(2), vec![0..1]);
        assert_eq!(
            lines[0][0].style.foreground,
            Some(colors.fg(TermColor::Indexed(1)))
        );
        assert!(lines[2][0].style.bold && lines[2][0].style.foreground.is_none());
    }

    #[test]
    fn a_run_has_the_grid_s_background_and_inverse_swaps_it() {
        let colors = TerminalColors::of(rho_gui_frame::Theme::OkSolarP3);
        let blue = TermColor::Indexed(4);
        // On blue: the text keeps the default colour, the run is blue.
        let on_blue = CellPaint {
            fg: TermColor::Foreground,
            bg: blue,
            flags: 0,
        };
        let style = span_style(on_blue, colors).expect("a background");
        assert_eq!(style.foreground, None);
        assert_eq!(style.background, Some(colors.fg(blue)));
        // Inverse on the default colours: the surface's colour on the text's.
        let inverse = paint(TermColor::Foreground, TermCellFlags::INVERSE);
        let style = span_style(inverse, colors).expect("inverse");
        assert_eq!(style.foreground, Some(colors.background));
        assert_eq!(style.background, Some(colors.foreground));
        // Plain text is left to the editor.
        assert_eq!(span_style(paint(TermColor::Foreground, 0), colors), None);
    }

    #[test]
    fn underline_and_strikeout_each_mark_only_their_own_line() {
        let colors = TerminalColors::of(rho_gui_frame::Theme::OkSolarP3);
        let style = |flags| span_style(paint(TermColor::Foreground, flags), colors).unwrap();
        let under = style(TermCellFlags::UNDERLINE);
        assert!(under.underline && !under.strikethrough);
        let strike = style(TermCellFlags::STRIKEOUT);
        assert!(strike.strikethrough && !strike.underline);
        assert_eq!(strike.foreground, None);
    }

    fn layout(text: &str, screen: usize, gone: u64) -> Layout {
        Layout {
            text: text.to_owned(),
            screen,
            gone,
        }
    }

    /// History arriving above the live screen, as the host replays it on
    /// attaching, leaves a place on the screen on its line.
    #[test]
    fn a_place_on_the_screen_stays_as_history_arrives_above_it() {
        let old = layout("$ ls\nREADME", 0, 0);
        let newer = layout("one\ntwo\n$ ls\nREADME", 2, 0);
        let at = "$ ls\nRE".len();
        assert_eq!(newer.text[old.carry(at, &newer)..].to_owned(), "ADME");
    }

    /// A place in history stays on its line while newer lines arrive below
    /// it and the oldest are let go; counted from the end it would slip a
    /// line.
    #[test]
    fn a_place_in_history_stays_on_its_line_as_the_oldest_go() {
        let old = layout("a\nbee\nc\n$", 3, 4);
        let newer = layout("bee\nc\nd\n$", 3, 5);
        assert_eq!(
            newer.text[old.carry("a\nb".len(), &newer)..].to_owned(),
            "ee\nc\nd\n$"
        );
        // Let go of, it is the oldest line.
        assert_eq!(old.carry(0, &newer), 0);
    }

    /// The column is counted in characters, and held to a shorter line.
    #[test]
    fn a_place_keeps_its_column_in_characters() {
        let old = layout("猫猫x\n$", 1, 0);
        let newer = layout("猫猫x\nmore\n$", 2, 0);
        let at = "猫猫".len();
        assert_eq!(&newer.text[old.carry(at, &newer)..], "x\nmore\n$");
        let shorter = layout("猫\n$", 1, 0);
        assert_eq!(old.carry(at, &shorter), "猫".len());
    }

    #[test]
    fn the_caret_starts_at_the_line_in_view() {
        assert_eq!(line_start("ab\ncdef\ng", 0), 0);
        assert_eq!(line_start("ab\ncdef\ng", 1), 3);
        assert_eq!(line_start("ab\ncdef\ng", 2), 8);
        assert_eq!(line_start("ab", 5), 2);
    }
}
