//! The desk (`desk.Desk`): what waits in the dealer's hand, as a
//! read-only sheet of one-line rows, card 1 on row 1, under its own name
//! and count in the top-left corner. It is a glance: no cursor and no
//! selected row. The deal walks the cards, and a click opens a row. In a
//! quiet it shows none of them, only how long the quiet holds.

use std::cell::RefCell;
use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_dealer::desk::{DeskRow, DeskRows, Tone, desk_rows};
use rho_gui_frame::{
    Behaviour, CardHere, Keyed, Mode, NEW_THREAD, ScreenProps, Via, use_here, use_minute,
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
        let rows = desk_rows(&hand, minute.read().timestamp(), |address| {
            desk.host_of(address)
                .is_some_and(|host| away.contains(&host))
        });
        *kept.borrow_mut() = Some(rows);
    }
    // A quiet holds what waits back from the desk too: its note says how
    // long, as the status bar does, and changes as it counts down or ends.
    let quiet = {
        let _ = desk.focus_note.read();
        desk.focus.read().quiet_left(jiff::Timestamp::now())
    };
    let (count, rows) = shown(
        kept.borrow().clone().unwrap_or_default(),
        *desk.reading.read(),
        quiet,
    );
    let DeskRows {
        waiting, overflow, ..
    } = rows;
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
                        onclick: move |_| frame.open(overflow.first.clone()),
                        "{overflow.words}"
                    }
                }
            }
        }
    }
}

/// What the desk says beside its name, and the rows it shows of `rows`.
/// In a quiet it shows none, only how long the quiet holds (`quiet 45m`):
/// what waits stays held back until the quiet ends, as the deal holds it.
/// Otherwise how many wait, and what a skip holds out of the rows, said
/// quietly beside them; while the mail is still being read, how many
/// wait is not known yet.
fn shown(rows: DeskRows, reading: bool, quiet: Option<String>) -> (String, DeskRows) {
    if let Some(quiet) = quiet {
        return (quiet, DeskRows::default());
    }
    let count = match (reading, rows.skipped) {
        (true, _) => "reading…".to_owned(),
        (false, 0) => format!("{} wait", rows.wait_count),
        (false, skipped) => format!("{} wait · {skipped} skipped", rows.wait_count),
    };
    (count, rows)
}

/// One waiting row: its subject, quietly the thread it hangs in when it
/// is a tangent's (`from · …`), and exception tag, its first label and
/// its age, each a cell of the table's own column. A click on any of them
/// opens the row's card, on its column as a deal does.
#[component]
fn Row(row: DeskRow) -> Element {
    let desk = use_context::<Desk>();
    let card = row.card.clone();
    let open = move |_| desk.frame.open(card.clone());
    let tag = row.tag.map(|tag| {
        let tone = match tag.tone {
            Tone::Stop => "stop",
            Tone::Away => "away",
        };
        (tag.words, tone)
    });
    rsx! {
        div { class: "subject", onclick: open.clone(),
            span { class: "words", "{first_line(&row.subject)}" }
            if let Some(hangs_in) = &row.hangs_in {
                span { class: "hangs-in", "from · {first_line(hangs_in)}" }
            }
            if let Some((words, tone)) = tag {
                span { class: "tag {tone}", "{words}" }
            }
        }
        div { class: "label", onclick: open.clone(), "{row.label.as_deref().unwrap_or_default()}" }
        div { class: "age", onclick: open, "{first_line(&row.age)}" }
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// `i` opens a new unsent thread, as `new thread` does everywhere.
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
                .find(|command| command.spelling.name == NEW_THREAD.name)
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
/// left edge, left of the notch. The subjects take what the label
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
.desk .subject, .desk .label, .desk .age, .desk .more {
  white-space: nowrap; overflow: hidden; text-overflow: ellipsis; cursor: pointer;
}
.desk .subject { display: flex; color: var(--reading-text); }
.desk .subject .words { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.desk .subject .hangs-in {
  min-width: 0; max-width: 40%; flex-shrink: 0; overflow: hidden; text-overflow: ellipsis;
  margin-left: 12px; color: var(--quiet);
}
.desk .subject .tag { flex-shrink: 0; margin-left: 12px; }
.desk .tag.stop { color: var(--failed); }
.desk .tag.away { color: var(--quiet); }
.desk .label, .desk .age { text-align: right; color: var(--quiet); }
.desk .more { color: var(--quiet); }
"#;

#[cfg(test)]
mod tests {
    use rho_dealer::Address;

    use super::*;

    fn rows() -> DeskRows {
        DeskRows {
            wait_count: 3,
            skipped: 1,
            waiting: vec![DeskRow {
                subject: "Flaky clock test".to_owned(),
                hangs_in: None,
                tag: None,
                label: Some(":rho".to_owned()),
                age: "2h".to_owned(),
                card: Address::new("thread", "0/1"),
            }],
            overflow: None,
        }
    }

    /// In a quiet the desk says only how long it holds and shows no row,
    /// not even how many wait; without one it shows what waits.
    #[test]
    fn a_quiet_holds_what_waits_back_from_the_desk() {
        let (count, shown_rows) = shown(rows(), false, Some("quiet 45m".to_owned()));
        assert_eq!(count, "quiet 45m");
        assert_eq!(shown_rows, DeskRows::default());
        let (count, shown_rows) = shown(rows(), true, Some("quiet 45m".to_owned()));
        assert_eq!((count.as_str(), shown_rows.waiting.len()), ("quiet 45m", 0));
        let (count, shown_rows) = shown(rows(), false, None);
        assert_eq!(count, "3 wait · 1 skipped");
        assert_eq!(shown_rows, rows());
    }
}
