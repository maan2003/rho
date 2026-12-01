//! The desk (`desk.Desk`): what waits in the dealer's hand, as a
//! read-only sheet of one-line rows, card 1 on row 1, under its own name
//! and count in the top-left corner. It is a glance: no cursor and no
//! selected row. The deal walks the cards, and a click opens a row.

use std::cell::RefCell;
use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_dealer::desk::{DeskRow, DeskRows, Tone, desk_rows};
use rho_gui_frame::{
    Behaviour, CardHere, Keyed, Mode, ScreenProps, Via, WRITE_IDEA, use_here, use_minute,
    use_screen,
};

use crate::system::Desk;

#[component]
pub(crate) fn DeskScreen(props: ScreenProps) -> Element {
    let _ = props;
    let desk = use_context::<Desk>();
    use_screen(move || {
        Behaviour::new()
            .keys(move |key, mode| keys(desk, key, mode))
            .card(|| CardHere::None)
    });
    // Hidden, the desk keeps the rows it last drew and does not follow
    // the hand, which moves with every host's mail while another screen is
    // in view; shown again, it reads the hand afresh.
    let here = use_here();
    // Ages move on with the clock, not with the rank.
    let minute = use_minute(desk.frame);
    let kept = use_hook(|| Rc::new(RefCell::new(None::<DeskRows>)));
    if here.shown() || kept.borrow().is_none() {
        let hand = desk.hand.read();
        let away = desk.away_hosts();
        let rows = desk_rows(
            &hand,
            minute.read().timestamp(),
            |card| desk.project(card.address()).map(|project| project.name),
            |_| None,
            |address| {
                desk.host_of(address)
                    .is_some_and(|host| away.contains(&host))
            },
        );
        *kept.borrow_mut() = Some(rows);
    }
    let DeskRows {
        wait_count,
        skipped,
        waiting,
        overflow,
    } = kept.borrow().clone().unwrap_or_default();
    // What a skip holds out of the rows, said quietly beside them.
    let count = match skipped {
        0 => format!("{wait_count} wait"),
        skipped => format!("{wait_count} wait · {skipped} skipped"),
    };
    let frame = desk.frame;
    rsx! {
        style { {CSS} }
        div { class: "desk",
            div { class: "heading",
                span { class: "title", "desk" }
                span { class: "count", "{count}" }
            }
            div { class: "sheet",
                div { class: "table",
                    for row in waiting {
                        Row { key: "{row.card}", row }
                    }
                }
                if let Some(overflow) = overflow {
                    div {
                        class: "more",
                        onclick: move |_| frame.open_on_column(overflow.first.clone()),
                        "{overflow.words}"
                    }
                }
            }
        }
    }
}

/// One waiting row: its subject and exception tag, its project and its
/// age, each a cell of the table's own column. A click on any of them
/// opens the row's card, on its column as a deal does.
#[component]
fn Row(row: DeskRow) -> Element {
    let desk = use_context::<Desk>();
    let card = row.card.clone();
    let open = move |_| desk.frame.open_on_column(card.clone());
    let tag = row.tag.map(|tag| {
        let tone = match tag.tone {
            Tone::Approve => "approve",
            Tone::Stop => "stop",
            Tone::Away => "away",
        };
        (tag.words, tone)
    });
    rsx! {
        div { class: "subject", onclick: open.clone(),
            span { class: "words", "{first_line(&row.subject)}" }
            if let Some((words, tone)) = tag {
                span { class: "tag {tone}", "{words}" }
            }
        }
        div { class: "project", onclick: open.clone(), "{first_line(&row.project)}" }
        div { class: "age", onclick: open, "{first_line(&row.age)}" }
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// `i` starts a thread, as everywhere else a new idea is written.
fn keys(desk: Desk, key: &KeyboardData, mode: Mode) -> Keyed {
    if mode != Mode::Normal {
        return Keyed::Passed;
    }
    let modifiers = key.modifiers();
    if modifiers.ctrl() || modifiers.alt() || modifiers.meta() {
        return Keyed::Passed;
    }
    match key.key() {
        Key::Character(c) if c == "i" => {
            let frame = desk.frame;
            match frame
                .commands()
                .into_iter()
                .find(|command| command.spelling.name == WRITE_IDEA.name)
            {
                Some(command) => (command.run)(frame, Via::Keys, None),
                None => frame.echo("no system here starts a thread"),
            }
        }
        _ => return Keyed::Passed,
    }
    Keyed::Handled
}

/// The sheet is at most `92ch` wide and centred, with the reading inset
/// on either side when the window is narrower; the heading stands on its
/// left edge, left of the notch. The subjects take what the project
/// column (at most a quarter of the sheet) and the ages leave; both are
/// right-aligned, `24px` apart, and a tag stands `12px` after its subject.
/// The desk is a glance, not reading: rho-gui drew it in `14px` words on
/// `22px` rows, smaller than the reading rhythm, and so does this.
const CSS: &str = r#"
.desk {
  position: absolute; top: 0; left: 0; right: 0; bottom: 0; background: var(--reading-surface);
  font-size: 14px; line-height: 22px;
}
.desk .heading {
  position: absolute; top: 0; height: var(--top-row); line-height: var(--top-row);
  left: max(24px, calc(50% - 46ch)); right: calc(50% + 117px);
  display: flex; gap: 12px; white-space: nowrap; overflow: hidden;
}
.desk .title { color: var(--title); }
.desk .count { color: var(--quiet); }
.desk .sheet {
  position: absolute; top: calc(var(--top-row) + 14px); bottom: 0;
  left: 0; right: 0; margin: 0 auto; width: min(calc(100% - 48px), 92ch);
  overflow-y: auto;
}
.desk .table {
  display: grid; grid-template-columns: minmax(0, 1fr) fit-content(25%) auto; column-gap: 24px;
}
.desk .subject, .desk .project, .desk .age, .desk .more {
  white-space: nowrap; overflow: hidden; text-overflow: ellipsis; cursor: pointer;
}
.desk .subject { display: flex; color: var(--reading-text); }
.desk .subject .words { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.desk .subject .tag { flex-shrink: 0; margin-left: 12px; }
.desk .tag.approve { color: var(--attention); }
.desk .tag.stop { color: var(--failed); }
.desk .tag.away { color: var(--quiet); }
.desk .project, .desk .age { text-align: right; color: var(--quiet); }
.desk .more { color: var(--quiet); }
"#;
