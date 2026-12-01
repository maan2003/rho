//! A terminal as text to read: its scrollback and screen joined into
//! lines, soft-wrapped rows back into one, with the paint of each run of
//! cells. What a window shows in `NOR` (`agents.Terminal`).

use std::collections::HashMap;
use std::ops::Range;

use crate::protocol::{ScrollbackItem, TermCell, TermCellFlags, TermColor, TermRow, WireScreen};

/// The wire attributes that affect paint. Both views use the same palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CellPaint {
    pub fg: TermColor,
    pub bg: TermColor,
    /// The [`TermCellFlags`] that paint: bold, dim, italic, underline,
    /// inverse, strikeout, hidden.
    pub flags: u16,
}

impl CellPaint {
    pub fn from_cell(cell: &TermCell) -> Self {
        const ATTRS: u16 = TermCellFlags::BOLD
            | TermCellFlags::DIM
            | TermCellFlags::ITALIC
            | TermCellFlags::UNDERLINE
            | TermCellFlags::INVERSE
            | TermCellFlags::STRIKEOUT
            | TermCellFlags::HIDDEN;
        Self {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags & ATTRS,
        }
    }
}

/// The text, the line a viewer `offset` lines up into history has at
/// the bottom of its view, the line the live screen starts on, and where
/// each paint runs, by byte range.
pub struct Reading {
    pub text: String,
    pub row: usize,
    /// The first line of the live screen: those above it are history.
    pub screen: usize,
    pub runs: HashMap<CellPaint, Vec<Range<usize>>>,
}

/// `screen` as text, read from a viewport `offset` lines up.
pub fn reading(screen: &WireScreen, offset: usize) -> Reading {
    let physical = screen
        .scrollback
        .iter()
        .map(|item| match item {
            ScrollbackItem::Line(row) => reading_row(row),
            ScrollbackItem::Gap(lost) => {
                ReadingRow::plain(format!("· · · {lost} lines lost · · ·"))
            }
        })
        .chain(screen.rows.iter().map(reading_row))
        .collect::<Vec<_>>();
    join_reading_rows(physical, offset, screen.scrollback.len())
}

struct ReadingRow {
    text: String,
    wrapped: bool,
    painted: Vec<(Range<usize>, CellPaint)>,
}

impl ReadingRow {
    fn plain(text: String) -> Self {
        Self {
            text,
            wrapped: false,
            painted: Vec::new(),
        }
    }
}

fn reading_row(row: &TermRow) -> ReadingRow {
    let mut reading = ReadingRow::plain(String::new());
    reading.wrapped = row
        .cells
        .last()
        .is_some_and(|cell| cell.flags & TermCellFlags::WRAPLINE != 0);
    for cell in &row.cells {
        if cell.flags & TermCellFlags::WIDE_SPACER != 0 {
            continue;
        }
        let start = reading.text.len();
        if cell.flags & TermCellFlags::HIDDEN != 0 {
            reading.text.push(' ');
        } else {
            reading.text.push(cell.c);
            if let Some(extra) = &cell.extra {
                reading.text.push_str(extra);
            }
        }
        let paint = CellPaint::from_cell(cell);
        if let Some((last, previous)) = reading.painted.last_mut()
            && *previous == paint
        {
            last.end = reading.text.len();
        } else {
            reading.painted.push((start..reading.text.len(), paint));
        }
    }
    if !reading.wrapped {
        let retained = reading.text.trim_end().len();
        // Keep coloured background cells, even spaces at the right edge.
        let coloured_end = reading
            .painted
            .iter()
            .rev()
            .find(|(_, paint)| {
                paint.bg != TermColor::DEFAULT_BG || paint.flags & TermCellFlags::INVERSE != 0
            })
            .map_or(0, |(range, _)| range.end);
        let retained = retained.max(coloured_end);
        reading.text.truncate(retained);
        reading.painted.retain_mut(|(range, _)| {
            range.end = range.end.min(retained);
            range.start < range.end
        });
    }
    reading
}

type PaintRuns = HashMap<CellPaint, Vec<Range<usize>>>;

/// `physical` rows as a [`Reading`], the live screen's from index
/// `screen_from` on.
fn join_reading_rows(
    physical: Vec<ReadingRow>,
    scroll_offset: usize,
    screen_from: usize,
) -> Reading {
    let target = physical.len().saturating_sub(1 + scroll_offset);
    let mut text = String::new();
    let mut runs: PaintRuns = Default::default();
    let mut row = 0;
    let mut screen = None;
    let mut line = 0;
    for (index, part) in physical.into_iter().enumerate() {
        if index == target {
            row = line;
        }
        if index >= screen_from && screen.is_none() {
            screen = Some(line);
        }
        let base = text.len();
        for (range, paint) in part.painted {
            runs.entry(paint)
                .or_default()
                .push(base + range.start..base + range.end);
        }
        text.push_str(&part.text);
        if !part.wrapped {
            text.push('\n');
            line += 1;
        }
    }
    text.truncate(text.trim_end_matches('\n').len());
    let last = text.lines().count().saturating_sub(1);
    Reading {
        row: row.min(last),
        screen: screen.unwrap_or(line).min(last),
        text,
        runs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_reading_preserves_characters_and_joins_soft_wraps() {
        let cell = |c, extra: Option<&str>, flags| TermCell {
            c,
            extra: extra.map(str::to_owned),
            flags,
            ..Default::default()
        };
        let first = TermRow {
            cells: vec![
                cell('猫', Some("\u{20dd}"), TermCellFlags::WIDE),
                cell(' ', None, TermCellFlags::WIDE_SPACER),
                cell(' ', None, TermCellFlags::WRAPLINE),
            ],
        };
        let second = TermRow {
            cells: vec![
                cell('a', None, 0),
                cell('x', None, TermCellFlags::HIDDEN),
                cell('b', None, 0),
                cell(' ', None, 0),
            ],
        };
        let physical = vec![
            ReadingRow::plain("older".into()),
            reading_row(&first),
            reading_row(&second),
            ReadingRow::plain("".into()),
        ];
        let reading = join_reading_rows(physical, 2, 2);
        assert_eq!(
            (reading.text, reading.row),
            ("older\n猫\u{20dd} a b".into(), 1)
        );
        // The screen starts on the second row, which the first row's soft
        // wrap joins to it: the line they make is the screen's.
        assert_eq!(reading.screen, 1);
    }

    #[test]
    fn read_mode_keeps_paint_for_a_wide_cell_and_trailing_background() {
        let red = TermColor::Indexed(1);
        let blue = TermColor::Rgb(20, 30, 80);
        let cell = |c, fg, bg, flags| TermCell {
            c,
            extra: None,
            fg,
            bg,
            flags,
        };
        let first = TermRow {
            cells: vec![
                cell('猫', red, TermColor::DEFAULT_BG, TermCellFlags::WIDE),
                cell(
                    ' ',
                    red,
                    TermColor::DEFAULT_BG,
                    TermCellFlags::WIDE_SPACER | TermCellFlags::WRAPLINE,
                ),
            ],
        };
        let second = TermRow {
            cells: vec![cell(' ', red, blue, 0), TermCell::default()],
        };
        let Reading {
            text,
            row: point,
            runs,
            ..
        } = join_reading_rows(
            vec![
                ReadingRow::plain("old".into()),
                reading_row(&first),
                reading_row(&second),
            ],
            1,
            1,
        );
        assert_eq!((text.as_str(), point), ("old\n猫 ", 1));
        assert_eq!(runs[&CellPaint::from_cell(&first.cells[0])], vec![4..7]);
        assert_eq!(runs[&CellPaint::from_cell(&second.cells[0])], vec![7..8]);
    }
}
