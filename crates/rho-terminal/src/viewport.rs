//! Where a viewer of a terminal looks: the live screen, or some way up
//! into its scrollback.

use crate::protocol::{ScrollbackItem, TermRow, WireScreen};

/// One viewer's place in a terminal. Each view of the same
/// [`WireScreen`] keeps its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Viewport {
    /// Whole lines scrolled up into history; 0 pins to the live screen.
    offset: usize,
    /// [`WireScreen::appended`] as of the last [`Self::follow`].
    seen: u64,
}

/// A line the viewport shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisibleLine<'a> {
    Row {
        row: &'a TermRow,
        /// Draw the cursor over this column.
        cursor: Option<u16>,
    },
    /// This many lines scrolled by without being delivered.
    Gap(u64),
}

impl Viewport {
    /// On the live screen.
    pub fn new(screen: &WireScreen) -> Self {
        Self {
            offset: 0,
            seen: screen.appended,
        }
    }

    /// Lines scrolled up into history; 0 on the live screen.
    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn is_live(&self) -> bool {
        self.offset == 0
    }

    /// Takes in what the screen received since the last call: scrolled
    /// up, the viewed lines stay where they are while history arrives
    /// below them.
    pub fn follow(&mut self, screen: &WireScreen) {
        let delta = screen.appended - self.seen;
        self.seen = screen.appended;
        if self.offset > 0 {
            self.offset = self
                .offset
                .saturating_add(delta as usize)
                .min(screen.scrollback.len());
        }
    }

    /// Moves `delta` lines up (positive) or down into history, never past
    /// the oldest line or below the live screen. Whether it moved.
    pub fn scroll_by(&mut self, delta: isize, screen: &WireScreen) -> bool {
        let limit = screen.scrollback.len() as isize;
        let offset = (self.offset as isize).saturating_add(delta).clamp(0, limit) as usize;
        let moved = offset != self.offset;
        self.offset = offset;
        moved
    }

    /// To the oldest line kept.
    pub fn to_oldest(&mut self, screen: &WireScreen) {
        self.offset = screen.scrollback.len();
    }

    /// Back on the live screen.
    pub fn show_live(&mut self) {
        self.offset = 0;
    }

    /// The window of lines shown: as many as the live screen has, shifted
    /// up into scrollback by the offset. The cursor shows only on the live
    /// screen.
    pub fn lines<'a>(&self, screen: &'a WireScreen) -> Vec<VisibleLine<'a>> {
        let height = screen.rows.len().max(1);
        let scrollback = &screen.scrollback;
        let total = scrollback.len() + screen.rows.len();
        let offset = self.offset.min(scrollback.len());
        let end = total - offset;
        let start = end.saturating_sub(height);
        let cursor = &screen.cursor;
        (start..end)
            .map(|index| {
                if index < scrollback.len() {
                    match &scrollback[index] {
                        ScrollbackItem::Line(row) => VisibleLine::Row { row, cursor: None },
                        ScrollbackItem::Gap(lost) => VisibleLine::Gap(*lost),
                    }
                } else {
                    let row_index = index - scrollback.len();
                    let at_cursor =
                        offset == 0 && cursor.visible && usize::from(cursor.row) == row_index;
                    VisibleLine::Row {
                        row: &screen.rows[row_index],
                        cursor: at_cursor.then_some(cursor.col),
                    }
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{TermCell, TermCursor, TermCursorShape, TermScreen, TermServerFrame};

    fn row(text: &str) -> TermRow {
        TermRow {
            cells: text
                .chars()
                .map(|c| TermCell {
                    c,
                    ..Default::default()
                })
                .collect(),
        }
    }

    fn text(line: &VisibleLine<'_>) -> String {
        match line {
            VisibleLine::Row { row, .. } => row.text(),
            VisibleLine::Gap(lost) => format!("gap {lost}"),
        }
    }

    fn screen(limit: usize) -> WireScreen {
        let mut screen = WireScreen::new(limit);
        screen.apply(TermServerFrame::Snapshot(TermScreen {
            cols: 4,
            rows: vec![row("s0"), row("s1")],
            cursor: TermCursor {
                row: 1,
                col: 2,
                visible: true,
                shape: TermCursorShape::Block,
            },
            application_scroll: false,
        }));
        screen
    }

    fn history(screen: &mut WireScreen, lines: &[&str], lost: u64) {
        screen.apply(TermServerFrame::History {
            lines: lines.iter().map(|line| row(line)).collect(),
            lost,
        });
    }

    #[test]
    fn live_shows_the_screen_with_its_cursor() {
        let mut screen = screen(8);
        history(&mut screen, &["h0", "h1"], 0);
        let view = Viewport::new(&screen);
        let lines = view.lines(&screen);
        assert_eq!(lines.iter().map(text).collect::<Vec<_>>(), ["s0", "s1"]);
        assert!(matches!(
            lines[1],
            VisibleLine::Row {
                cursor: Some(2),
                ..
            }
        ));
        assert!(matches!(lines[0], VisibleLine::Row { cursor: None, .. }));
    }

    #[test]
    fn scrolled_up_the_lines_stay_while_history_arrives() {
        let mut screen = screen(8);
        history(&mut screen, &["h0", "h1", "h2"], 0);
        let mut view = Viewport::new(&screen);
        view.follow(&screen);
        assert!(view.scroll_by(2, &screen));
        assert_eq!(
            view.lines(&screen).iter().map(text).collect::<Vec<_>>(),
            ["h1", "h2"],
            "no cursor in history"
        );
        history(&mut screen, &["h3"], 5);
        view.follow(&screen);
        assert_eq!(
            view.lines(&screen).iter().map(text).collect::<Vec<_>>(),
            ["h1", "h2"]
        );
        assert_eq!(view.offset(), 4, "a gap and a line arrived below");
    }

    /// Once the ring is full its length stops growing, but the lines in it
    /// still move: the viewport follows the count of lines appended, not
    /// the ring's length.
    #[test]
    fn scrolled_up_in_a_full_ring_the_lines_stay() {
        let mut screen = screen(4);
        history(&mut screen, &["h0", "h1", "h2", "h3"], 0);
        let mut view = Viewport::new(&screen);
        view.follow(&screen);
        view.scroll_by(2, &screen);
        assert_eq!(
            view.lines(&screen).iter().map(text).collect::<Vec<_>>(),
            ["h2", "h3"]
        );
        history(&mut screen, &["h4"], 0);
        view.follow(&screen);
        assert_eq!(
            view.lines(&screen).iter().map(text).collect::<Vec<_>>(),
            ["h2", "h3"]
        );
        // The oldest line goes; the view clamps at the oldest kept.
        history(&mut screen, &["h5", "h6", "h7"], 0);
        view.follow(&screen);
        assert_eq!(
            view.lines(&screen).iter().map(text).collect::<Vec<_>>(),
            ["h4", "h5"]
        );
    }

    #[test]
    fn on_the_live_screen_history_does_not_move_the_view() {
        let mut screen = screen(8);
        let mut view = Viewport::new(&screen);
        history(&mut screen, &["h0"], 0);
        view.follow(&screen);
        assert!(view.is_live());
        assert!(!view.scroll_by(-1, &screen), "not below the live screen");
        assert!(view.scroll_by(5, &screen));
        assert_eq!(view.offset(), 1, "not past the oldest line");
        view.to_oldest(&screen);
        assert_eq!(view.offset(), 1);
    }
}
