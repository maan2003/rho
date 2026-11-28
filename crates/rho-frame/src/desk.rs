//! The Desk shows only what waits in the dealer's hand (`desk.Desk`): a
//! read-only sheet of one-line rows, card 1 on row 1, under its own name
//! and count in the top-left corner. It is a glance: no cursor and no
//! selected row. The deal walks the cards, and a click opens a row.

use gpui::prelude::*;
use gpui::{App, Context, FocusHandle, Focusable, SharedString, WeakEntity, Window, div, px};
pub(crate) use rho_agent_hosts::hosts::HostsAway;
use rho_dealer::Address;
pub(crate) use rho_dealer::desk::desk_rows;
use rho_dealer::desk::{DeskRow, DeskRows, Tone};
use rho_window::layout::{
    BAND_GAP_PX, DESK_MAX_CH, Notch, READING_INSET_PX, TOP_GAP_PX, TOP_ROW_PX, heading_room,
    sheet_left,
};
use theme::ActiveTheme as _;

use crate::frame::Frame;
use crate::phone::Layout;
use crate::surface::{CardHere, Subject, Surface};

/// The share of the sheet the project column may take at most.
const PROJECT_SHARE: f32 = 0.25;
/// The space between a subject and its tag; columns stand twice as far
/// apart.
const CELL_GAP_PX: f32 = 12.;

/// The Desk's view: the rows of the hand, drawn as they are. Nothing on it
/// takes a cursor; its keys are the window's.
pub(crate) struct DeskView {
    rows: DeskRows,
    /// The frame, which opens a clicked row's card.
    frame: WeakEntity<Frame>,
    focus: FocusHandle,
    /// Whether the rows were last drawn for a phone, where a row keeps its
    /// place under the thumb.
    phone: bool,
}

fn tone_color(tone: Tone, cx: &App) -> gpui::Hsla {
    match tone {
        Tone::Approve => rho_window::style::attention_color(cx),
        Tone::Stop => rho_window::style::failed_color(cx),
        Tone::Away => cx.theme().colors().text_muted.into(),
    }
}

impl DeskView {
    pub fn new(frame: WeakEntity<Frame>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            rows: DeskRows::default(),
            frame,
            focus: cx.focus_handle(),
            phone: Layout::of(window.viewport_size().width) == Layout::Phone,
        }
    }

    pub(crate) fn set_rows(&mut self, mut rows: DeskRows, hold: bool, cx: &mut Context<Self>) {
        if hold && self.phone {
            // Update displayed words in place. A newly ranked row can't
            // take the place of one the user is about to tap.
            DeskRows::keep_order(&mut rows.waiting, &self.rows.waiting);
        }
        if rows != self.rows {
            self.rows = rows;
            cx.notify();
        }
    }

    fn open(&self, card: Address, window: &mut Window, cx: &mut App) {
        if let Some(frame) = self.frame.upgrade() {
            frame.update(cx, |frame, cx| frame.open_row(&card, window, cx));
        }
    }

    /// The laptop sheet: one column of subjects, each with its exception
    /// tag, then the projects and the ages, each column as wide as its
    /// widest cell and right-aligned, so every row lines up without
    /// measuring a glyph. The project column takes at most its share of
    /// the sheet. A click on any cell of a row opens its card.
    fn sheet(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (text, muted) = {
            let colors = cx.theme().colors();
            (colors.text, colors.text_muted)
        };
        let subjects: Vec<_> = self
            .rows
            .waiting
            .iter()
            .map(|row| {
                Self::cell("subject", row, cx)
                    .flex()
                    .gap(px(CELL_GAP_PX))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(text)
                            .child(first_line(&row.subject).to_owned()),
                    )
                    .children(row.tag.as_ref().map(|tag| {
                        div()
                            .flex_none()
                            .text_color(tone_color(tag.tone, cx))
                            .child(tag.words.clone())
                    }))
            })
            .collect();
        let mut right = |column: &str, cell: fn(&DeskRow) -> &str| {
            if self.rows.waiting.iter().all(|row| cell(row).is_empty()) {
                return None;
            }
            let cells: Vec<_> = self
                .rows
                .waiting
                .iter()
                .map(|row| {
                    Self::cell(column, row, cx)
                        .text_right()
                        .truncate()
                        .text_color(muted)
                        // An empty cell still holds its row's line.
                        .child(match first_line(cell(row)) {
                            "" => "\u{00a0}".to_owned(),
                            words => words.to_owned(),
                        })
                })
                .collect();
            Some(div().flex_none().flex().flex_col().children(cells))
        };
        let projects = right("project", |row| &row.project)
            .map(|column| column.max_w(gpui::relative(PROJECT_SHARE)));
        let ages = right("age", |row| &row.age);
        div()
            .w_full()
            .flex()
            .gap(px(CELL_GAP_PX * 2.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .children(subjects),
            )
            .children(projects)
            .children(ages)
    }

    /// One cell of a laptop row: a single line that opens the row's card.
    fn cell(column: &str, row: &DeskRow, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let card = row.card.clone();
        div()
            .id(SharedString::from(format!("desk-{column}-{}", row.card)))
            .w_full()
            .whitespace_nowrap()
            .overflow_hidden()
            .on_click(cx.listener(move |this, _, window, cx| this.open(card.clone(), window, cx)))
    }

    /// A phone row: the subject and project, then the exception tag or the
    /// card's current words on a second line.
    fn compact(&self, row: &DeskRow, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let colors = cx.theme().colors();
        let card = row.card.clone();
        let extra = match &row.tag {
            Some(tag) => Some((tag.words.clone(), tone_color(tag.tone, cx))),
            None => row
                .flash
                .clone()
                .map(|words| (words, colors.text_muted.into())),
        };
        div()
            .id(SharedString::from(format!("desk-row-{}", row.card)))
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(colors.text)
                            .child(row.subject.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(gpui::relative(0.45))
                            .truncate()
                            .text_color(colors.text_muted)
                            .child(row.project.clone()),
                    ),
            )
            .children(extra.map(|(words, color)| {
                div()
                    .pl_4()
                    .truncate()
                    .text_color(color)
                    .child(first_line(&words).to_owned())
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.open(card.clone(), window, cx)))
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

impl Surface for DeskView {
    fn title(&self, _cx: &App) -> String {
        "desk".into()
    }

    /// The Desk's name and count are its own top-left corner.
    fn draws_top_left(&self, _cx: &App) -> bool {
        true
    }

    /// No row is ever the Desk's subject: it has no cursor.
    fn subject(&self, _: Option<rho_dealer::facts::Seen>, _cx: &App) -> Subject {
        Subject::None
    }

    fn card(&self, _cx: &App) -> CardHere {
        CardHere::None
    }
}

impl Focusable for DeskView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DeskView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size().width;
        self.phone = Layout::of(viewport) == Layout::Phone;
        let colors = cx.theme().colors();
        // The frame sets the buffer font on the screen's layer.
        let ch = rho_window::layout::ch(&window.text_style(), window);
        // The count is global and quiet. The dealer focus and hosts away
        // are the status bar's to say.
        let count = div()
            .flex_none()
            .text_color(colors.text_muted)
            .child(format!("{} wait", self.rows.wait_count));
        let overflow = self.rows.overflow.as_ref().map(|overflow| {
            let first = overflow.first.clone();
            div()
                .id("desk-more")
                .truncate()
                .text_color(colors.text_muted)
                .child(overflow.words.clone())
                .on_click(
                    cx.listener(move |this, _, window, cx| this.open(first.clone(), window, cx)),
                )
        });
        let root = div()
            .key_context(crate::keys::DESK)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.editor_background);
        if self.phone {
            // A phone's status line already names the Desk.
            let rows: Vec<_> = self
                .rows
                .waiting
                .iter()
                .map(|row| self.compact(row, cx))
                .collect();
            return root.child(
                div()
                    .id("desk-sheet")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(count)
                    .children(rows)
                    .children(overflow),
            );
        }
        let sheet = (viewport - px(READING_INSET_PX) * 2.).min(ch * DESK_MAX_CH);
        let left = sheet_left(viewport, sheet);
        let rows = self.sheet(cx);
        // On a laptop the Desk's name and count are its top-left corner,
        // left of the notch, on the table's own left edge.
        let heading = div()
            .flex_none()
            .h(px(TOP_ROW_PX))
            .pl(left)
            .flex()
            .items_center()
            .gap(px(BAND_GAP_PX))
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .max_w(heading_room(left, Notch::of(viewport)))
                    .flex()
                    .gap(px(BAND_GAP_PX))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(
                        div()
                            .flex_none()
                            .text_color(rho_window::style::title_color(cx))
                            .child(self.title(cx)),
                    )
                    .child(count),
            );
        root.child(heading).child(
            div()
                .id("desk-sheet")
                .flex_1()
                .min_h_0()
                .w(sheet)
                .mx_auto()
                .mt(px(TOP_GAP_PX))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .child(rows)
                .children(overflow),
        )
    }
}
