//! The window as drawn: the screens, the notch mask, the top-right status
//! bar, and the prompt over a dimmed screen.

use std::ops::Range;

use blitz_traits::node_id::NodeId;
use dioxus_native::NodeHandle;
use dioxus_native::prelude::*;
use rho_agent_hosts::hosts::{Reach, notice};

use crate::frame::use_frame;
use crate::{Address, Answer, FocusNote, Mode, ModelStuck, Shape, Takes};

/// The frame's own rules, in the theme's tokens ([`crate::Theme`]).
pub const CSS: &str = include_str!("frame.css");

/// The whole window; the binary's root component renders it once, under
/// [`crate::use_frame_root`].
/// `recording @a` before the mode while `Q` records, as Zed's mode
/// indicator said: a component of its own, as each recorded key changes
/// what it reads.
#[component]
fn Recording() -> Element {
    let frame = use_frame();
    rsx! {
        if let Some(register) = frame.recording() {
            span { class: "frame-quiet", "recording @{register}" }
        }
    }
}

/// The mode word's look (`design.Top-Right Global Status Bar`): `NOR`
/// quiet, `INS` in teal, `MOCK` in `attention`.
fn mode_class(mode: Mode) -> &'static str {
    match mode {
        Mode::Normal => "frame-mode",
        Mode::Insert => "frame-mode frame-ins",
        Mode::Mock => "frame-mode frame-mock",
    }
}

#[component]
pub fn FrameView() -> Element {
    #[cfg(test)]
    tests::WINDOW_DRAWN.set(tests::WINDOW_DRAWN.get() + 1);
    let frame = use_frame();
    let kept = frame.kept();
    // Whether a prompt is open, not what it holds: the prompt draws itself
    // on each key ([`Prompt`]), and the window only as one opens or closes.
    let asking = frame.is_asking();
    let class = if asking {
        "frame frame-asking"
    } else {
        "frame"
    };
    // A prompt types what it is given, so the mode says INS while one is
    // open, as rho-gui's did.
    let (mode, word) = if asking {
        (Mode::Insert, Mode::Insert.word())
    } else {
        (frame.mode(), frame.mode_word())
    };
    // The echo hides the quiet notices for its few seconds, never the
    // focus nor what is red (`window.Status line`).
    let echo = frame.echo_line();
    let status = {
        let needed = frame.hosts_read_here();
        let hosts = frame.hosts();
        let needed: Vec<&str> = hosts
            .iter()
            .filter(|host| needed.contains(&host.id))
            .map(|host| host.name.as_str())
            .collect();
        let notices: Vec<(String, &str)> = notice(
            hosts
                .iter()
                .map(|host| (host.name.as_str(), Reach::of(&host.status))),
            &needed,
        )
        .into_iter()
        .filter(|notice| notice.alarm || echo.is_none())
        .map(|notice| {
            (
                notice.words,
                if notice.alarm {
                    "frame-lost"
                } else {
                    "frame-quiet"
                },
            )
        })
        .collect();
        let pairing = match echo {
            Some(_) => None,
            None => crate::pairing::notice(&frame.attention().read()),
        };
        let focus = frame.published::<FocusNote>().and_then(|note| (note.0)());
        let stuck = match echo {
            Some(_) => Vec::new(),
            None => frame
                .published::<ModelStuck>()
                .map(|stuck| (stuck.0)())
                .unwrap_or_default(),
        };
        rsx! {
            if let Some(echo) = echo {
                span { class: "frame-echo", "{echo}" }
            }
            if let Some(focus) = focus {
                span { class: "frame-quiet", "{focus}" }
            }
            for (words, class) in notices {
                span { class: "{class}", "{words}" }
            }
            for words in stuck {
                span { class: "frame-quiet", "{words}" }
            }
            if let Some((words, wanted)) = pairing {
                span { class: if wanted { "frame-attention" } else { "frame-quiet" }, "{words}" }
            }
        }
    };
    let css = use_hook(|| frame.css());
    // A screen set in its own face, such as a terminal's, sets the window
    // in it while it is in view: the status bar and the prompt here, the
    // screen in its slot. Not the root: the kept screens are laid out
    // while hidden, and a face there would restyle and relay every one of
    // them each time the screen in view changes it.
    let face = frame
        .face()
        .map(|face| format!("font-family: {face};"))
        .unwrap_or_default();
    rsx! {
        style { {frame.theme().tokens()} }
        style { {CSS} }
        style { {css} }
        // rho's words are English, and message prose hyphenates by it.
        div {
            class,
            lang: "en",
            tabindex: 0,
            onmounted: move |event| frame.rooted(event.data()),
            onkeydown: move |event| frame.keydown(&event),
            onwheel: move |event| frame.wheel(&event),
            for (address, here) in kept {
                ScreenSlot { key: "{address}/{here.serial}", address, serial: here.serial }
            }
            StripEdge {}
            if frame.notch_masked() {
                div { class: "frame-notch" }
            }
            div { class: "frame-status", style: face.clone(),
                {status}
                Recording {}
                span { class: mode_class(mode), "{word}" }
            }
            if asking {
                div { class: "frame-dim" }
                Prompt { face: face.clone() }
            }
        }
    }
}

/// The right edge of a column with panes attached beside it (`chat.Thread`
/// sees): a quiet tick for each, at most a few. A component of its own, so
/// a terminal coming or going draws only it.
#[component]
fn StripEdge() -> Element {
    let frame = use_frame();
    let beside = frame.beside().min(STRIP_TICKS);
    rsx! {
        if beside > 0 {
            div { class: "frame-strip-edge",
                for tick in 0..beside {
                    div { key: "{tick}" }
                }
            }
        }
    }
}

/// The most ticks the strip's edge shows.
const STRIP_TICKS: usize = 4;

/// The open prompt: its question, the line typed, and the rows that
/// answer it, drawn again on each key.
#[component]
fn Prompt(face: String) -> Element {
    #[cfg(test)]
    tests::PROMPT_DRAWN.set(tests::PROMPT_DRAWN.get() + 1);
    let frame = use_frame();
    let Some(open) = frame.asking() else {
        return rsx! {};
    };
    rsx! {
        div { class: "frame-prompt", style: face,
                    {
                        let line = frame.line();
                        let answers = (open.prompt.answers)(&line);
                        let count = answers.len();
                        let (counted, missing) = choice(&open.prompt, &line, count, open.chosen);
                        // The rows shown keep the chosen one among them.
                        let first = open.chosen.saturating_sub(SHOWN - 1);
                        rsx! {
                            div { class: "frame-line",
                                span { class: "frame-question", "{open.prompt.question}" }
                                div { class: "frame-typed", {frame.line_view()} }
                                // Only a choice among rows is counted, as in
                                // rho-gui: not a line typed whole.
                                if let Some(counted) = counted {
                                    span { class: "frame-count", "{counted}" }
                                }
                            }
                            // A choice no row answers says so, so an empty
                            // list does not read as one still loading.
                            if let Some(missing) = missing {
                                div { class: "frame-missing", "{missing}" }
                            }
                            if answers.iter().any(|answer| matches!(answer.shape, Shape::Place { .. } | Shape::Found { .. })) {
                                {places(&answers, first, open.chosen)}
                            } else {
                                for (index, answer) in answers.into_iter().enumerate().skip(first).take(SHOWN) {
                                    div { class: if index == open.chosen { "frame-answer frame-chosen" } else { "frame-answer" },
                                        span { class: "frame-text",
                                            if let Shape::Led(lead) = &answer.shape {
                                                "{lead} "
                                            }
                                            {marked(&answer.text, &answer.marks)}
                                        }
                                        if let Shape::Given(given) = &answer.shape {
                                            span { class: "frame-given", "{given}" }
                                        }
                                        span { class: "frame-word", "{answer.word}" }
                                        span { class: "frame-keys", "{answer.keys}" }
                                    }
                                }
                            }
                        }
                    }
        }
    }
}

/// How many answers the prompt shows at once, as rho-gui does.
const SHOWN: usize = 8;

/// For a prompt one of whose `count` rows answers it, as rho-gui drew it:
/// which row is chosen of how many, `0/0` when none, and what the rows
/// say when none answers the typed `line`. Nothing for a prompt the line
/// answers.
fn choice(
    prompt: &crate::Prompt,
    line: &str,
    count: usize,
    chosen: usize,
) -> (Option<String>, Option<&'static str>) {
    if prompt.takes != Takes::Row {
        return (None, None);
    }
    let at = if count == 0 {
        0
    } else {
        chosen.min(count - 1) + 1
    };
    let missing = (count == 0 && !line.trim().is_empty()).then(|| {
        match prompt
            .searching
            .as_ref()
            .is_some_and(|searching| searching())
        {
            true => "searching…",
            false => "no match",
        }
    });
    (Some(format!("{at}/{count}")), missing)
}

/// `Places`' rows, as rho-gui drew them: each place's name, detail and
/// word in a column every place shares, so they line up; a column no
/// place fills takes no room. The word starts at three quarters of the
/// row at least, so it stays put across queries with short names. The columns
/// are as wide as every row needs, not only the rows shown, so they stay where
/// they are as the rows scroll: a row the grid lays out but does not show holds
/// the longest names, details and words ([`Measure`]). Words found in a message
/// or note take a row of two lines, its place over its line. A row is a grid
/// row: its background is one cell across it, under its own cells.
fn places(answers: &[Answer], first: usize, chosen: usize) -> Element {
    let measure = Measure::of(answers);
    let mut columns = vec!["minmax(0, max-content)"];
    let detail_column = (!measure.details.is_empty()).then(|| {
        columns.push("minmax(0, max-content)");
        columns.len()
    });
    let word_column = (!measure.words.is_empty()).then(|| {
        columns.push("auto");
        columns.len()
    });
    columns.push("1fr");
    let keys_column = columns.len();
    let style = format!("grid-template-columns: {};", columns.join(" "));
    let shown = answers.len().saturating_sub(first).min(SHOWN);
    rsx! {
        div { class: "frame-places", style,
            // Keyed by answer, so a row that only moves keeps its laid-out
            // words and only its place in the grid changes.
            for (row, (index, answer)) in answers.iter().enumerate().skip(first).take(SHOWN).enumerate() {
                PlaceRow {
                    key: "{answer.key}",
                    answer: answer.clone(),
                    row: row + 1,
                    chosen: index == chosen,
                    detail_column,
                    word_column,
                    keys_column,
                }
            }
            MeasureRow { measure, row: shown + 1, detail_column, word_column }
        }
    }
}

/// The longest names, details and words of every place row, by
/// characters up to what a row sets ([`SET_CHARS`]): what the columns are
/// measured by. Letters are not all as wide, so each column is measured by
/// every one nearly as long as its longest, a few at most. A name is
/// measured with the `away` after it.
#[derive(Clone, PartialEq, Default)]
struct Measure {
    names: Vec<(String, bool)>,
    details: Vec<String>,
    words: Vec<String>,
}

impl Measure {
    fn of(answers: &[Answer]) -> Self {
        let places = || {
            answers.iter().filter_map(|answer| match &answer.shape {
                Shape::Place { detail, away, .. } => Some((answer, detail, *away)),
                _ => None,
            })
        };
        let names = longest(places().map(|(answer, _, away)| {
            let tag = if away { AWAY.len() + 1 } else { 0 };
            (length(&answer.text) + tag, (answer.text.clone(), away))
        }));
        let details = longest(places().map(|(_, detail, _)| (length(detail), detail.clone())));
        let words =
            longest(places().map(|(answer, ..)| (length(&answer.word), answer.word.clone())));
        Self {
            names,
            details,
            words,
        }
    }
}

/// How many characters of `text` a row sets.
fn length(text: &str) -> usize {
    text.chars().take(SET_CHARS).count()
}

/// The texts of `lengths` nearly as long as the longest (three quarters
/// of it, or more), longest first, at most [`MEASURED`]; none when every
/// one is empty.
fn longest<T: PartialEq>(lengths: impl Iterator<Item = (usize, T)>) -> Vec<T> {
    let mut lengths: Vec<_> = lengths.filter(|(length, _)| *length > 0).collect();
    lengths.sort_by_key(|(length, _)| std::cmp::Reverse(*length));
    let most = lengths.first().map_or(0, |(length, _)| *length);
    let mut kept: Vec<T> = Vec::new();
    for (length, text) in lengths {
        if length * 4 < most * 3 || kept.len() == MEASURED {
            break;
        }
        if !kept.contains(&text) {
            kept.push(text);
        }
    }
    kept
}

/// The most texts a column is measured by.
const MEASURED: usize = 12;

/// The tag after the name of a place whose host is away.
const AWAY: &str = "away";

/// The row that holds [`Measure`]: each text laid out in its column, on
/// one another, so the columns are as wide as the widest, but no taller
/// than nothing.
#[component]
fn MeasureRow(
    measure: Measure,
    row: usize,
    detail_column: Option<usize>,
    word_column: Option<usize>,
) -> Element {
    let at = |column: usize| format!("grid-row: {row}; grid-column: {column};");
    rsx! {
        for (name, away) in measure.names {
            div { class: "frame-measure frame-measure-text", style: at(1),
                {marked(&name, &[])}
                if away {
                    span { class: "frame-away", " {AWAY}" }
                }
            }
        }
        if let Some(column) = detail_column {
            for detail in measure.details {
                div { class: "frame-measure frame-measure-detail", style: at(column), {marked(&detail, &[])} }
            }
        }
        if let Some(column) = word_column {
            for word in measure.words {
                div { class: "frame-measure frame-measure-word", style: at(column), {marked(&word, &[])} }
            }
            // The words start no further left than the last quarter of
            // the row, whatever the names and details before them.
            div { class: "frame-measure frame-measure-lead", style: "grid-row: {row}; grid-column: 1 / {column};" }
        }
    }
}

#[component]
fn PlaceRow(
    answer: Answer,
    row: usize,
    chosen: bool,
    detail_column: Option<usize>,
    word_column: Option<usize>,
    keys_column: usize,
) -> Element {
    let at = |column: usize| format!("grid-row: {row}; grid-column: {column};");
    let back = format!("grid-row: {row}; grid-column: 1 / -1;");
    // The chosen row's cells say so too, for its quiet words to read
    // brighter on its fill.
    let chosen = if chosen { " frame-chosen" } else { "" };
    let class = format!("frame-back{chosen}");
    match &answer.shape {
        Shape::Found { line, line_marks } => rsx! {
            div { class, style: back }
            div { class: "frame-found{chosen}", style: "grid-row: {row}; grid-column: 1 / -1;",
                div { class: "frame-text", {marked(&answer.text, &answer.marks)} }
                div { class: "frame-found-line", {marked(line, line_marks)} }
            }
        },
        Shape::Place {
            detail,
            detail_marks,
            word_marks,
            waits,
            away,
        } => rsx! {
            div { class, style: back }
            div { class: "frame-text", style: at(1),
                {marked(&answer.text, &answer.marks)}
                if *away {
                    span { class: "frame-away", " {AWAY}" }
                }
            }
            if let Some(column) = detail_column {
                div { class: if *waits { "frame-detail frame-waits{chosen}" } else { "frame-detail{chosen}" }, style: at(column),
                    {marked(detail, detail_marks)}
                }
            }
            if let Some(column) = word_column {
                div { class: "frame-word{chosen}", style: at(column), {marked(&answer.word, word_marks)} }
            }
            div { class: "frame-keys{chosen}", style: at(keys_column), "{answer.keys}" }
        },
        Shape::Row | Shape::Given(_) | Shape::Led(_) => rsx! {
            div { class, style: back }
            div { class: "frame-text", style: at(1), {marked(&answer.text, &answer.marks)} }
            div { class: "frame-keys{chosen}", style: at(keys_column), "{answer.keys}" }
        },
    }
}

/// The most characters of a text the prompt sets. It is 104 `ch` wide and
/// words average well over half a `ch`, so the rest would only go under
/// the row's ellipsis, after costing its shaping: a card's words or a
/// status can run to pages.
const SET_CHARS: usize = 208;

/// `text` with the bytes in `marks` drawn `marked`: the letters the typed
/// words matched. Marks are display ranges on character boundaries; one
/// past the end is cut. Past [`SET_CHARS`] the text is cut, with an
/// ellipsis.
fn marked(text: &str, marks: &[Range<usize>]) -> Element {
    let cut = text.char_indices().nth(SET_CHARS).map(|(at, _)| at);
    let text = cut.map_or(text, |cut| &text[..cut]);
    let mut parts: Vec<(bool, &str)> = Vec::new();
    let mut at = 0;
    for mark in marks {
        let end = mark.end.min(text.len());
        if mark.start < at
            || mark.start >= end
            || !text.is_char_boundary(mark.start)
            || !text.is_char_boundary(end)
        {
            continue;
        }
        if mark.start > at {
            parts.push((false, &text[at..mark.start]));
        }
        parts.push((true, &text[mark.start..end]));
        at = end;
    }
    if at < text.len() {
        parts.push((false, &text[at..]));
    }
    if cut.is_some() {
        parts.push((false, "…"));
    }
    rsx! {
        for (is_mark, part) in parts {
            if is_mark {
                span { class: "frame-mark", "{part}" }
            } else {
                "{part}"
            }
        }
    }
}

/// One kept screen: its hold on the frame, and the system's component.
/// It gives the hold back when it leaves the document. `serial` is the
/// hold's: a new hold for the same place is a new slot.
#[component]
fn ScreenSlot(address: Address, serial: u64) -> Element {
    let frame = use_frame();
    let held = address.clone();
    let here = use_context_provider(move || {
        frame
            .here_of(&held)
            .expect("the frame makes a screen's hold when it opens the place")
    });
    use_drop(move || here.drop_all());
    // The screen's element, and the element in it that last took the
    // keys (an editor, a guest), which loses them when another screen
    // comes into view.
    let mut element = use_hook(|| CopyValue::new(None::<NodeHandle>));
    let mut typing = use_hook(|| CopyValue::new(None::<NodeId>));
    let mut was_shown = use_hook(|| CopyValue::new(false));
    // In `NOR` the keys are the window's: whenever the screen in view
    // leaves `INS` (`escape`, or the screen itself after a send), the
    // focus goes back from what typed to the frame. A screen shown again
    // in `INS` gets the keys back where it was writing, so `backspace`
    // and the arrows reach its editor, not only letters.
    use_effect(move || {
        let shown = here.shown();
        let again = !was_shown.replace(shown) && shown;
        if !shown {
            return;
        }
        match (here.mode)() {
            Mode::Normal => frame.refocus(),
            Mode::Insert if again => {
                if let (Some(element), Some(typing)) = (element.peek().clone(), *typing.peek()) {
                    spawn(async move { give_keys_back(&element, typing) });
                }
            }
            Mode::Insert | Mode::Mock => {}
        }
    });
    let screen = frame.screen_of(&address);
    let face = here
        .shown()
        .then(|| frame.face())
        .flatten()
        .map(|face| format!("font-family: {face};"))
        .unwrap_or_default();
    rsx! {
        div {
            class: if here.shown() { "frame-screen" } else { "frame-screen frame-hidden" },
            style: face,
            onmounted: move |event: MountedEvent| element.set(event.data().downcast::<NodeHandle>().cloned()),
            // Read once the event is dispatched: the document is busy
            // until then.
            onfocusin: move |_| {
                spawn(async move {
                    let focused = element
                        .peek()
                        .as_ref()
                        .and_then(|element| element.try_doc().map(|doc| doc.get_focussed_node_id()));
                    if let Some(focused) = focused {
                        typing.set(focused);
                    }
                });
            },
            match screen {
                Some(Screen) => rsx! { Screen { address: address.clone() } },
                None => rsx! { div { class: "frame-gone", "nothing is at {address}" } },
            }
        }
    }
}

/// Focuses `typing` again, if it is still in the screen at `element` and
/// does not hold the keys already.
fn give_keys_back(element: &NodeHandle, typing: NodeId) {
    let mut doc = element.doc_mut();
    if doc.get_focussed_node_id() == Some(typing) {
        return;
    }
    let mut node = Some(typing);
    while let Some(id) = node {
        if id == element.node_id() {
            doc.set_focus_to(typing);
            return;
        }
        node = doc.get_node(id).and_then(|node| node.parent);
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use blitz_dom::Document as _;
    use blitz_traits::shell::{ColorScheme, Viewport};
    use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::{
        Code, Location, NamedKey,
    };
    use dioxus_native::prelude::dioxus_html::{HasKeyboardData, ModifiersInteraction};
    use dioxus_native::prelude::*;
    use dioxus_native::{DioxusDocument, DocumentConfig};

    use crate::{Address, Font, Frame, ScreenProps, Start, System, Theme, use_frame_root};

    /// A system whose places are empty screens, two of them found by
    /// name, with a command that acts on the blank in view.
    struct Blank;

    static STOP_BLANK: crate::Spelling = crate::Spelling {
        name: "stop blank",
        aliases: &[],
        argument: None,
    };

    thread_local! {
        /// The hand the window deals from.
        static HAND: std::cell::Cell<Option<Signal<rho_dealer::Hand>>> = const { std::cell::Cell::new(None) };
        /// Whether a model is out of reach, as the chat system says.
        static STUCK: std::cell::Cell<Option<Signal<Vec<String>>>> = const { std::cell::Cell::new(None) };
        /// The dealer focus's note, as the desk says it.
        static FOCUS: std::cell::Cell<Option<Signal<Option<String>>>> = const { std::cell::Cell::new(None) };
        /// How often `Blank` was asked what it finds.
        static ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// The pieces `Blank` has left to hand on, and has handed on.
        static PIECES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static HANDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// Where `stop blank` ran, each time it did, and the card there.
        static STOPPED: std::cell::RefCell<Vec<(Option<Address>, crate::CardHere)>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    impl System for Blank {
        fn kinds(&self) -> &'static [&'static str] {
            &["blank"]
        }

        fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
            if *address == Address::new("blank", "counted") {
                return Some(CountedScreen);
            }
            if self.is_pane(address) {
                return Some(GuestScreen);
            }
            let busy = ["busy", "strip"].map(|key| Address::new("blank", key));
            match busy.contains(address) {
                true => Some(BusyScreen),
                false => Some(BlankScreen),
            }
        }

        /// `blank:strip` has two panes beside it.
        fn attached(&self, place: &Address) -> Vec<Address> {
            match *place == Address::new("blank", "strip") {
                true => vec![
                    Address::new("blank", "pane-1"),
                    Address::new("blank", "pane-2"),
                ],
                false => Vec::new(),
            }
        }

        fn is_pane(&self, address: &Address) -> bool {
            address.rest().starts_with("pane-")
        }

        /// `blank:clock` and `blank:bare`; and while `PIECES` are left,
        /// one `blank:piece-N` at a time, a tenth of a millisecond each.
        fn find(&self) -> crate::Finds {
            ASKED.set(ASKED.get() + 1);
            let found = |key: &str, title: &str, description: &str| {
                Rc::new(crate::Found {
                    address: Address::new("blank", key),
                    title: title.to_owned(),
                    description: description.to_owned(),
                    thread: None,
                    recency: 0,
                    also: Vec::new(),
                })
            };
            let left = PIECES.get();
            if left > 0 {
                PIECES.set(left - 1);
                HANDED.set(HANDED.get() + 1);
                std::thread::sleep(std::time::Duration::from_micros(100));
                let n = HANDED.get();
                return crate::Finds::Part {
                    listed: vec![found(&format!("piece-{n}"), &format!("Piece {n}"), "")],
                    gone: Vec::new(),
                    new: left - 1,
                };
            }
            crate::Finds::Every(
                [
                    found("clock", "Flaky clock test", "tide"),
                    found("bare", "Bare room", ""),
                ]
                .into_iter()
                .chain(
                    (1..=HANDED.get())
                        .map(|n| found(&format!("piece-{n}"), &format!("Piece {n}"), "")),
                )
                .collect(),
            )
        }

        /// `blank:faced` is set in its own face.
        fn face(&self, address: &Address) -> Option<&'static str> {
            (*address == Address::new("blank", "faced")).then_some("Faced Mono")
        }

        /// `stop blank` acts on any blank but `blank:bare`.
        fn commands(&self, frame: Frame) -> Vec<crate::Command> {
            let target = match frame.here() {
                Some(here) if here != Address::new("blank", "bare") => {
                    crate::Target::Here(here.to_string())
                }
                _ => crate::Target::Shown("nothing to stop".to_owned()),
            };
            vec![
                crate::Command::new(&STOP_BLANK, |frame, _, _| {
                    STOPPED.with(|stopped| {
                        stopped.borrow_mut().push((frame.here(), frame.card_here()))
                    });
                })
                .target(target),
            ]
        }
    }

    #[allow(non_snake_case)]
    fn BlankScreen(_: ScreenProps) -> Element {
        // Hiding its point under a prompt, as a thread does.
        let frame = crate::use_frame();
        let asked = frame.is_asking();
        DRAWN.set(DRAWN.get() + 1);
        rsx! { div { class: if asked { "asked" } else { "" } } }
    }

    /// Whether `blank:busy` still acts on the keys it took.
    #[derive(Clone, Copy)]
    struct Busy(Signal<bool>);

    thread_local! {
        /// How often a blank screen was drawn.
        static DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// How often the window and the prompt were drawn ([`FrameView`],
        /// [`Prompt`]).
        pub(super) static WINDOW_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static PROMPT_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// The letters `blank:busy` took, each with the mode it was in.
        static TAKEN: std::cell::RefCell<Vec<(String, crate::Mode)>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Takes every letter: `i` writes, `e` says so on the echo line, as a
    /// terminal says it dropped a key, and `g` keeps it busy, as a reader
    /// moving the point does, until the test says it is done.
    #[allow(non_snake_case)]
    fn BusyScreen(_: ScreenProps) -> Element {
        let Busy(busy) = use_context::<Busy>();
        let here = crate::use_here();
        let frame = crate::use_frame();
        crate::use_screen(move || {
            crate::Behaviour::new()
                .keys(move |key, mode| {
                    let Key::Character(letter) = key.key() else {
                        return crate::Keyed::Passed;
                    };
                    TAKEN.with(|taken| taken.borrow_mut().push((letter.clone(), mode)));
                    match letter.as_str() {
                        "i" => {
                            let mut mode = here.mode;
                            mode.set(crate::Mode::Insert);
                        }
                        "g" => {
                            let mut busy = busy;
                            busy.set(true);
                        }
                        "e" => frame.echo("busy: input dropped"),
                        _ => {}
                    }
                    crate::Keyed::Handled
                })
                .busy(move || busy())
        });
        rsx! { div {} }
    }

    /// A raw guest: `i` types into it, and typing it takes every key the
    /// frame passes, as a terminal does.
    #[allow(non_snake_case)]
    fn GuestScreen(_: ScreenProps) -> Element {
        let here = crate::use_here();
        crate::use_screen(move || {
            crate::Behaviour::new()
                .live()
                .keys(move |key, mode| match mode {
                    crate::Mode::Insert => crate::Keyed::Handled,
                    crate::Mode::Normal if key.key() == Key::Character("i".into()) => {
                        let mut mode = here.mode;
                        mode.set(crate::Mode::Insert);
                        crate::Keyed::Handled
                    }
                    crate::Mode::Normal | crate::Mode::Mock => crate::Keyed::Passed,
                })
        });
        rsx! { div {} }
    }

    /// What the counted screen's memo and effect read.
    #[derive(Clone, Copy)]
    struct Source(Signal<u32>);

    thread_local! {
        /// How often the counted screen's memo and effect ran, and what
        /// its memo last gave.
        static COUNTED: std::cell::Cell<(u32, u32, u32)> = const { std::cell::Cell::new((0, 0, 0)) };
    }

    #[allow(non_snake_case)]
    fn CountedScreen(_: ScreenProps) -> Element {
        let Source(source) = use_context::<Source>();
        let memo = crate::use_shown_memo(move || {
            let (runs, effects, last) = COUNTED.get();
            COUNTED.set((runs + 1, effects, last));
            source() * 10
        });
        crate::use_shown_effect(move || {
            let _ = source();
            let (runs, effects, last) = COUNTED.get();
            COUNTED.set((runs, effects + 1, last));
        });
        let value = memo();
        let (runs, effects, _) = COUNTED.get();
        COUNTED.set((runs, effects, value));
        rsx! { div { "{value}" } }
    }

    /// A key as the window gets it.
    struct Pressed(Key, Modifiers);

    impl ModifiersInteraction for Pressed {
        fn modifiers(&self) -> Modifiers {
            self.1
        }
    }

    impl HasKeyboardData for Pressed {
        fn key(&self) -> Key {
            self.0.clone()
        }

        fn code(&self) -> Code {
            Code::Unidentified
        }

        fn location(&self) -> Location {
            Location::Standard
        }

        fn is_auto_repeating(&self) -> bool {
            false
        }

        fn is_composing(&self) -> bool {
            false
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    fn press(key: Key) -> Rc<KeyboardData> {
        chord(key, Modifiers::empty())
    }

    fn chord(key: Key, modifiers: Modifiers) -> Rc<KeyboardData> {
        Rc::new(KeyboardData::new(Pressed(key, modifiers)))
    }

    /// A prompt line that types letters at its end and takes `backspace`
    /// back, as a stand-in for the editor the binary gives the frame.
    #[derive(Clone, Copy)]
    struct TypedLine(Signal<String>);

    impl crate::Line for TypedLine {
        fn text(&self) -> String {
            (self.0)()
        }

        fn start(&self, text: &str) {
            let mut line = self.0;
            line.set(text.to_owned());
        }

        fn key(&self, key: &KeyboardData) -> bool {
            let mut line = self.0;
            match key.key() {
                Key::Character(c) => line.write().push_str(&c),
                Key::Named(NamedKey::Backspace) => {
                    line.write().pop();
                }
                _ => return false,
            }
            true
        }

        fn view(&self) -> Element {
            rsx! { "{self.text()}" }
        }
    }

    fn window() -> Element {
        let line = use_context_provider(|| TypedLine(Signal::new(String::new())));
        use_frame_root(line, || {
            let db = rho_db::RhoDb::in_memory();
            Start {
                attention: rho_ledger::attention::Attention::open(db.clone()),
                db,
                runtime: tokio::runtime::Handle::current(),
                systems: vec![|frame| {
                    // A hand to deal from, as the desk publishes it.
                    let hand = Signal::new(rho_dealer::Hand::default());
                    HAND.set(Some(hand));
                    frame.publish(crate::Dealt(hand));
                    let stuck = Signal::new(Vec::new());
                    STUCK.set(Some(stuck));
                    frame.publish(crate::ModelStuck(Memo::new(move || stuck.read().clone())));
                    let focus = Signal::new(None);
                    FOCUS.set(Some(focus));
                    frame.publish(crate::FocusNote(focus));
                    Rc::new(Blank)
                }],
                hosts: Vec::new(),
                first: Address::new("blank", "a"),
                font: Font {
                    family: "Rho Font".to_owned(),
                    weight: 400,
                },
                theme: Theme::OkSolarP3,
            }
        });
        use_context_provider(|| Busy(Signal::new(false)));
        use_context_provider(|| Source(Signal::new(0)));
        rsx! { super::FrameView {} }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
    }

    /// The window, drawn once, and its frame; in the runtime entered.
    fn open() -> (VirtualDom, Frame) {
        let mut dom = VirtualDom::new(window);
        dom.rebuild_in_place();
        let frame: Frame = dom.in_scope(ScopeId::APP, consume_context);
        (dom, frame)
    }

    /// `close and deal` on a place the deal brings straight back: the
    /// place closes and opens again in one tick, and its screen is drawn
    /// with a hold on the frame that is still there.
    #[test]
    fn a_place_closed_and_opened_in_one_tick_draws_again() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let thread = Address::new("blank", "b");
        dom.in_runtime(|| frame.open(thread.clone()));
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            frame.close();
            frame.open(thread.clone());
        });
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            let here = frame.here_of(&thread).expect("the place is kept");
            assert!(here.shown());
        });
    }

    /// A kept screen's shown memo and effect do nothing while another
    /// is in view, however often what they read changes, and catch up
    /// once when it comes back.
    #[test]
    fn a_hidden_screen_runs_its_shown_memo_and_effect_only_when_back() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let Source(mut source) = dom.in_scope(ScopeId::APP, consume_context);
        let counted = Address::new("blank", "counted");
        // Every task and effect the change woke, then the render.
        let settle = |dom: &mut VirtualDom| {
            for _ in 0..4 {
                dom.process_events();
                dom.render_immediate_to_vec();
            }
        };
        COUNTED.set((0, 0, 0));
        dom.in_runtime(|| frame.open(counted.clone()));
        settle(&mut dom);
        assert_eq!(COUNTED.get(), (1, 1, 0), "made once, the effect run once");
        dom.in_runtime(|| source.set(1));
        settle(&mut dom);
        assert_eq!(COUNTED.get(), (2, 2, 10), "in view, both follow");
        dom.in_runtime(|| frame.open(Address::new("blank", "b")));
        settle(&mut dom);
        for value in 2..6 {
            dom.in_runtime(|| source.set(value));
            settle(&mut dom);
        }
        assert_eq!(COUNTED.get(), (2, 2, 10), "hidden, neither ran");
        dom.in_runtime(|| frame.open(counted.clone()));
        settle(&mut dom);
        assert_eq!(COUNTED.get(), (3, 3, 50), "back in view, each ran once");
    }

    /// A place restored at start has not been opened; opening it, or
    /// opening it again from behind another, is; showing it because the
    /// place in front closed is not.
    #[test]
    fn only_the_users_open_counts_as_opening_a_place() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let first = Address::new("blank", "a");
        let term = Address::new("blank", "term");
        let opened = |address: &Address| {
            let here = frame.here_of(address).expect("the place is kept");
            *here.opened.peek()
        };
        dom.in_runtime(|| assert_eq!(opened(&first), 0));
        dom.in_runtime(|| frame.open(term.clone()));
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            assert_eq!(opened(&term), 1);
            frame.open(first.clone());
            assert_eq!(opened(&first), 1);
            frame.open(term.clone());
            assert_eq!(opened(&term), 2);
            frame.close();
            assert_eq!(frame.here(), Some(first.clone()));
            assert_eq!(opened(&first), 1);
        });
    }

    /// An unsent thread started from its screen is remembered right behind the
    /// place the user is back on, and turns into its thread where it
    /// stands, in view or not, the thread's older place going.
    #[test]
    fn a_remembered_place_is_replaced_where_it_stands() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (dom, frame) = open();
        let (a, b, unsent, thread) = (
            Address::new("blank", "a"),
            Address::new("blank", "b"),
            Address::new("blank", "unsent"),
            Address::new("blank", "thread"),
        );
        dom.in_runtime(|| {
            for address in [&thread, &a, &b] {
                frame.open(address.clone());
            }
            frame.remember(unsent.clone());
            assert_eq!(
                frame.recent()[..4],
                [b.clone(), unsent.clone(), a.clone(), thread.clone()]
            );
            frame.replace(&unsent, thread.clone());
            assert_eq!(frame.recent()[..3], [b.clone(), thread.clone(), a.clone()]);
            assert!(!frame.recent().contains(&unsent));
            assert_eq!(
                frame
                    .recent()
                    .iter()
                    .filter(|held| **held == thread)
                    .count(),
                1
            );
            // In view, the new name is what is shown.
            frame.open(unsent.clone());
            frame.replace(&unsent, a.clone());
            assert_eq!(frame.here(), Some(a.clone()));
            assert_eq!(frame.recent().iter().filter(|held| **held == a).count(), 1);
            // Not among the places, nothing moves.
            let before = frame.recent();
            frame.replace(&unsent, b.clone());
            assert_eq!(frame.recent(), before);
        });
    }

    /// An unsent thread written in turns into its thread still in `INS`:
    /// a key typed before the thread's screen says how it takes keys waits
    /// for it, and never runs as the window's `NOR` key (`q` closing the
    /// place).
    #[test]
    fn a_place_replaced_while_written_in_keeps_its_keys() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let (unsent, thread) = (
            Address::new("blank", "unsent"),
            Address::new("blank", "thread"),
        );
        dom.in_runtime(|| frame.open(unsent.clone()));
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            let mut mode = frame.here_of(&unsent).expect("the place is kept").mode;
            mode.set(crate::Mode::Insert);
            frame.replace(&unsent, thread.clone());
            assert_eq!(frame.mode(), crate::Mode::Insert);
            assert!(frame.take(&press(Key::Character("q".into()))));
            assert_eq!(frame.here(), Some(thread.clone()), "q did not close it");
        });
    }

    /// A visit brings a place to the front without repeating it, so
    /// flipping between two places never grows the order: there is no
    /// stack to pile up.
    #[test]
    fn a_visit_brings_a_place_to_the_front_without_repeating_it() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (dom, frame) = open();
        let [first, b, c] = ["a", "b", "c"].map(|key| Address::new("blank", key));
        dom.in_runtime(|| {
            frame.open(b.clone());
            frame.open(c.clone());
            frame.open(b.clone());
            assert_eq!(frame.recent(), [b.clone(), c.clone(), first.clone()]);
            for step in 0..1_000 {
                frame.open(if step % 2 == 0 { c.clone() } else { b.clone() });
            }
            assert_eq!(frame.recent(), [b.clone(), c.clone(), first.clone()]);
        });
    }

    /// Closing what is in view hands the front to the place visited
    /// before it, which is not necessarily the one opened before it; a
    /// place behind can close too, and with nothing left the desk is.
    #[test]
    fn closing_returns_to_the_previous_visit() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (dom, frame) = open();
        let [first, b, c, d] = ["a", "b", "c", "d"].map(|key| Address::new("blank", key));
        let desk = Address::new(crate::DESK, "");
        dom.in_runtime(|| {
            for address in [&b, &c, &b, &d] {
                frame.open(address.clone());
            }
            frame.close();
            assert_eq!(frame.here(), Some(b.clone()));
            frame.close_place(&c);
            assert_eq!(frame.recent(), [b.clone(), first.clone()]);
            frame.close();
            frame.close();
            assert_eq!(frame.recent(), [desk.clone()]);
            frame.close();
            assert_eq!(frame.recent(), [desk.clone()], "the desk stays");
        });
    }

    /// The desk never takes a recent place's slot: from thread A, `tab`
    /// to the desk and `tab` back, then `space f` and `enter` on the blank
    /// line flips to B, the place before A, never back to the desk; the
    /// desk is among the places only while in view (`window.Places`).
    #[test]
    fn the_desk_never_takes_a_recent_slot() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let [first, b, a] = ["a", "bare", "clock"].map(|key| Address::new("blank", key));
        let desk = Address::new(crate::DESK, "");
        dom.in_runtime(|| {
            frame.open(b.clone());
            frame.open(a.clone());
        });
        dom.render_immediate_to_vec();
        dom.render_immediate_to_vec();
        let take = |dom: &VirtualDom, key: Rc<KeyboardData>| dom.in_runtime(|| frame.take(&key));
        take(&dom, press(Key::Named(NamedKey::Escape)));
        take(&dom, press(Key::Named(NamedKey::Tab)));
        assert_eq!(dom.in_runtime(|| frame.here()), Some(desk.clone()));
        assert_eq!(
            dom.in_runtime(|| frame.recent()),
            [desk.clone(), a.clone(), b.clone(), first.clone()],
            "in view, the desk is the front"
        );
        take(&dom, press(Key::Named(NamedKey::Tab)));
        assert_eq!(dom.in_runtime(|| frame.here()), Some(a.clone()));
        assert_eq!(
            dom.in_runtime(|| frame.recent()),
            [a.clone(), b.clone(), first.clone()],
            "left, the desk is no recent place"
        );
        dom.render_immediate_to_vec();
        take(&dom, press(Key::Character(" ".to_owned())));
        take(&dom, press(Key::Character("f".to_owned())));
        for _ in 0..20 {
            let rows = dom.in_scope(ScopeId::APP, || {
                (frame.asking().expect("places asks").prompt.answers)("")
            });
            if !rows.is_empty() {
                break;
            }
            runtime.block_on(async {
                let wait = dom.wait_for_work();
                let _ = tokio::time::timeout(std::time::Duration::from_millis(20), wait).await;
            });
            dom.render_immediate_to_vec();
        }
        take(&dom, press(Key::Named(NamedKey::Enter)));
        assert_eq!(dom.in_runtime(|| frame.here()), Some(b.clone()));
        assert!(!dom.in_runtime(|| frame.recent()).contains(&desk));
        // By name, `desk` still finds it.
        dom.in_scope(ScopeId::APP, || {
            frame.places();
            crate::Line::start(&use_context::<TypedLine>(), "desk");
        });
        let mut rows = Vec::new();
        for _ in 0..20 {
            rows = dom.in_scope(ScopeId::APP, || {
                (frame.asking().expect("places asks").prompt.answers)("desk")
            });
            if rows.iter().any(|row| row.text == "desk") {
                break;
            }
            runtime.block_on(async {
                let wait = dom.wait_for_work();
                let _ = tokio::time::timeout(std::time::Duration::from_millis(20), wait).await;
            });
            dom.render_immediate_to_vec();
        }
        assert_eq!(
            rows.first().map(|row| row.text.as_str()),
            Some("desk"),
            "{:?}",
            rows.iter().map(|row| &row.text).collect::<Vec<_>>()
        );
    }

    /// Coming back to a place brings its screen back as it was left, the
    /// same hold; a place closed and opened again is a fresh screen.
    #[test]
    fn bringing_a_place_back_keeps_its_screen() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let [transcript, page] = ["transcript", "page"].map(|key| Address::new("blank", key));
        let serial = |address: &Address| frame.here_of(address).map(|here| here.serial);
        dom.in_runtime(|| frame.open(transcript.clone()));
        dom.render_immediate_to_vec();
        let kept = dom.in_runtime(|| serial(&transcript)).expect("a hold");
        dom.in_runtime(|| {
            frame.open(page.clone());
            frame.open(transcript.clone());
        });
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            assert_eq!(frame.recent()[..2], [transcript.clone(), page.clone()]);
            assert_eq!(serial(&transcript), Some(kept));
            frame.close();
            frame.open(transcript.clone());
        });
        dom.render_immediate_to_vec();
        let fresh = dom.in_runtime(|| serial(&transcript)).expect("a hold");
        assert_ne!(fresh, kept);
    }

    /// A place made ready has its screen made behind the one in view,
    /// without being a recent place; brought, it is that same screen. A
    /// place no longer ahead, and never brought, gives its screen back.
    #[test]
    fn a_place_made_ready_comes_up_as_the_screen_made_for_it() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let [card, next, later] = ["card", "next", "later"].map(|key| Address::new("blank", key));
        let serial = |address: &Address| frame.here_of(address).map(|here| here.serial);
        runtime.block_on(async { tokio::time::pause() });
        let idle = |dom: &mut VirtualDom| {
            runtime.block_on(async {
                let wait = dom.wait_for_work();
                let _ = tokio::time::timeout(std::time::Duration::from_millis(1), wait).await;
            });
            dom.render_immediate_to_vec();
        };
        // Waits out the rest, in tokio's paused time, and draws.
        let rest = |dom: &mut VirtualDom| {
            runtime.block_on(async {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                let wait = dom.wait_for_work();
                let _ = tokio::time::timeout(std::time::Duration::from_millis(20), wait).await;
            });
            dom.render_immediate_to_vec();
        };
        dom.in_runtime(|| {
            frame.open(card.clone());
            frame.ready(Some(later.clone()));
            frame.ready(Some(next.clone()));
        });
        dom.render_immediate_to_vec();
        dom.in_runtime(|| assert_eq!(serial(&next), None, "not made in the key's frame"));
        // Keys read on: each puts the rest off.
        let read_on = |dom: &mut VirtualDom| {
            runtime.block_on(tokio::time::sleep(std::time::Duration::from_millis(200)));
            dom.in_runtime(|| frame.take(&press(Key::Character("j".into()))));
        };
        for _ in 0..3 {
            read_on(&mut dom);
        }
        runtime.block_on(tokio::time::sleep(std::time::Duration::from_millis(200)));
        idle(&mut dom);
        dom.in_runtime(|| assert_eq!(serial(&next), None, "not made while the keys come"));
        rest(&mut dom);
        let made = dom.in_runtime(|| {
            assert!(!frame.recent().contains(&next), "ahead is not recent");
            assert_eq!(serial(&later), None, "only the latest is made");
            let here = frame.here_of(&next).expect("a screen made ahead");
            assert!(!here.shown());
            here.serial
        });
        dom.in_runtime(|| frame.open(next.clone()));
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            assert_eq!(frame.recent()[0], next);
            assert_eq!(serial(&next), Some(made), "the screen made ahead");
            frame.ready(Some(later.clone()));
        });
        rest(&mut dom);
        dom.in_runtime(|| {
            assert!(serial(&later).is_some());
            frame.ready(None);
            assert_eq!(serial(&later), None, "given back at once");
            assert_eq!(serial(&next), Some(made), "a recent place keeps its own");
        });
    }

    /// A remembered place ages from right behind the screen in view like
    /// any other; remembering the screen in view moves nothing.
    #[test]
    fn a_remembered_place_ages_like_any_other() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (dom, frame) = open();
        let [first, thread, unsent, page, term] =
            ["a", "thread", "unsent", "page", "term"].map(|key| Address::new("blank", key));
        dom.in_runtime(|| {
            frame.open(thread.clone());
            frame.remember(unsent.clone());
            frame.open(page.clone());
            frame.open(term.clone());
            assert_eq!(
                frame.recent(),
                [
                    term.clone(),
                    page.clone(),
                    thread.clone(),
                    unsent.clone(),
                    first.clone()
                ]
            );
            frame.remember(thread.clone());
            assert_eq!(
                frame.recent(),
                [
                    term.clone(),
                    thread.clone(),
                    page.clone(),
                    unsent.clone(),
                    first.clone()
                ]
            );
            let before = frame.recent();
            frame.remember(term.clone());
            assert_eq!(frame.recent(), before);
        });
    }

    /// A choice among rows is counted, `0/0` included, and says when no
    /// row answers what is typed, or that rows may still come; a line
    /// typed whole is not counted, whatever rows it offers.
    #[test]
    fn a_choice_counts_its_rows_and_says_when_none_answers() {
        let picker = crate::Prompt::new("places:", |_| Vec::new(), |_, _, _| {}).chooses_row();
        assert_eq!(
            super::choice(&picker, "zzz", 0, 0),
            (Some("0/0".into()), Some("no match"))
        );
        assert_eq!(
            super::choice(&picker, "  ", 0, 0),
            (Some("0/0".into()), None)
        );
        assert_eq!(
            super::choice(&picker, "clock", 3, 1),
            (Some("2/3".into()), None)
        );
        assert_eq!(
            super::choice(&picker, "clock", 3, 9),
            (Some("3/3".into()), None)
        );
        let searching = crate::Prompt::new("places:", |_| Vec::new(), |_, _, _| {})
            .chooses_row()
            .searching(|| true);
        assert_eq!(
            super::choice(&searching, "clock", 0, 0),
            (Some("0/0".into()), Some("searching…"))
        );
        for line in [
            crate::Prompt::new("rename to:", |_| Vec::new(), |_, _, _| {}),
            crate::Prompt::new("words:", |_| Vec::new(), |_, _, _| {}).completes_last_word(),
        ] {
            assert_eq!(super::choice(&line, "zzz", 0, 0), (None, None));
            assert_eq!(super::choice(&line, "zzz", 4, 0), (None, None));
        }
    }

    /// A model out of reach is said in the status bar, quietly, and the
    /// notice goes when it answers again; an echo has the room while it
    /// lasts.
    #[test]
    fn a_stuck_model_is_a_quiet_notice_in_the_status_bar() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut doc = DioxusDocument::new(
            VirtualDom::new(window),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let frame: Frame = doc.vdom.in_scope(ScopeId::APP, consume_context);
        let mut stuck = STUCK.get().expect("the chat system publishes it");
        // Each status word and its class.
        let said = |doc: &mut DioxusDocument| -> Vec<(String, String)> {
            doc.poll(None);
            let inner = doc.inner();
            inner
                .query_selector_all(".frame-status > span")
                .unwrap()
                .into_iter()
                .map(|id| {
                    let node = inner.get_node(id).unwrap();
                    let class = node
                        .attr(blitz_dom::local_name!("class"))
                        .unwrap_or_default();
                    (node.text_content(), class.to_owned())
                })
                .collect()
        };
        let stuck_on = || {
            vec![
                "lab · gpt stuck · 3".to_owned(),
                "home · gemini stuck · 1".to_owned(),
            ]
        };
        let notice = (stuck_on()[0].clone(), "frame-quiet".to_owned());
        let other = (stuck_on()[1].clone(), "frame-quiet".to_owned());
        assert!(!said(&mut doc).contains(&notice), "every model answers");
        doc.vdom.in_runtime(|| stuck.set(stuck_on()));
        let with = said(&mut doc);
        assert_eq!(
            with.iter()
                .filter(|said| **said == notice || **said == other)
                .count(),
            2,
            "one quiet notice for each host and provider: {with:?}"
        );
        doc.vdom.in_runtime(|| stuck.set(Vec::new()));
        assert!(!said(&mut doc).contains(&notice), "it answers again");
        doc.vdom.in_runtime(|| stuck.set(stuck_on()));
        doc.vdom
            .in_scope(ScopeId::APP, || frame.echo("done: Flaky clock"));
        let echoed = said(&mut doc);
        assert!(
            echoed.contains(&("done: Flaky clock".to_owned(), "frame-echo".to_owned()))
                && !echoed.contains(&notice),
            "an echo has the room while it lasts: {echoed:?}"
        );
        // The focus is no quiet notice: it stays beside the echo.
        let mut focus = FOCUS.get().expect("the desk publishes it");
        doc.vdom
            .in_runtime(|| focus.set(Some("focus :rho".to_owned())));
        let echoed = said(&mut doc);
        assert_eq!(
            echoed[..2],
            [
                ("done: Flaky clock".to_owned(), "frame-echo".to_owned()),
                ("focus :rho".to_owned(), "frame-quiet".to_owned())
            ],
            "{echoed:?}"
        );
    }

    /// An echo lasts its four seconds and goes, even when the screen that
    /// said it went first: a terminal that dropped a key, closed.
    #[test]
    fn an_echo_goes_after_its_life_though_its_screen_went_first() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        runtime.block_on(async { tokio::time::pause() });
        let busy = Address::new("blank", "busy");
        dom.in_runtime(|| frame.open(busy.clone()));
        // The place, then its screen.
        dom.render_immediate_to_vec();
        dom.render_immediate_to_vec();
        // The pairing prompt a first start opens goes.
        dom.in_runtime(|| frame.take(&press(Key::Named(NamedKey::Escape))));
        dom.in_runtime(|| frame.take(&press(Key::Character("e".into()))));
        let echo = |dom: &VirtualDom| dom.in_runtime(|| frame.echo_line());
        assert_eq!(echo(&dom).as_deref(), Some("busy: input dropped"));
        dom.in_runtime(|| frame.close());
        dom.render_immediate_to_vec();
        dom.in_runtime(|| assert!(frame.here_of(&busy).is_none(), "its screen is gone"));
        let wait = |dom: &mut VirtualDom, millis: u64| {
            runtime.block_on(async {
                tokio::time::sleep(std::time::Duration::from_millis(millis)).await;
                let work = dom.wait_for_work();
                let _ = tokio::time::timeout(std::time::Duration::from_millis(20), work).await;
            });
            dom.render_immediate_to_vec();
        };
        wait(&mut dom, 3_500);
        assert_eq!(
            echo(&dom).as_deref(),
            Some("busy: input dropped"),
            "within its life"
        );
        wait(&mut dom, 1_000);
        assert_eq!(echo(&dom), None, "gone after four seconds");
    }

    /// `show messages` lists what the echo line said, newest first, a line
    /// each and the first of several, and typing narrows them; it keeps the
    /// last hundred.
    #[test]
    fn show_messages_lists_the_echoes_newest_first() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (dom, frame) = open();
        dom.in_scope(ScopeId::APP, || {
            let listed = |line: &str| -> Vec<String> {
                let asking = frame.asking().expect("show messages asks");
                (asking.prompt.answers)(line)
                    .into_iter()
                    .map(|answer| answer.text)
                    .collect()
            };
            frame.run_named(crate::frame::SHOW_MESSAGES.name, None);
            assert_eq!(
                frame.echo_line().as_deref(),
                Some("show messages: nothing said yet")
            );
            frame.echo("lab away");
            frame.echo("done: Flaky clock\nsecond line");
            assert_eq!(frame.echo_line().as_deref(), Some("done: Flaky clock"));
            frame.run_named(crate::frame::SHOW_MESSAGES.name, None);
            assert_eq!(
                listed(""),
                [
                    "done: Flaky clock",
                    "lab away",
                    "show messages: nothing said yet"
                ]
            );
            assert_eq!(listed("LAB"), ["lab away"]);
            for n in 0..150 {
                frame.echo(format!("echo {n}"));
            }
            frame.run_named(crate::frame::SHOW_MESSAGES.name, None);
            let all = listed("");
            assert_eq!(all.len(), 100);
            assert_eq!((all[0].as_str(), all[99].as_str()), ("echo 149", "echo 50"));
        });
    }

    /// A screen's face sets the screen in view and the status bar in it,
    /// in `NOR` and `INS` alike, and never a kept screen behind it.
    #[test]
    fn a_face_sets_the_screen_in_view_and_not_the_kept_ones() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut doc = DioxusDocument::new(
            VirtualDom::new(window),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let frame: Frame = doc.vdom.in_scope(ScopeId::APP, consume_context);
        let faced = Address::new("blank", "faced");
        doc.vdom.in_runtime(|| frame.open(faced.clone()));
        // The family each of the shown screen, the kept one and the status
        // bar is set in.
        let families = |doc: &mut DioxusDocument| {
            doc.poll(None);
            let mut inner = doc.inner_mut();
            inner.resolve(0.0);
            let family = |selector: &str| {
                let node = inner.query_selector(selector).unwrap().unwrap();
                let styles = inner.get_node(node).unwrap().primary_styles().unwrap();
                format!("{:?}", styles.get_font().font_family)
            };
            [
                family(".frame-screen:not(.frame-hidden)"),
                family(".frame-hidden"),
                family(".frame-status"),
            ]
            .map(|family| family.contains("Faced Mono"))
        };
        assert_eq!(families(&mut doc), [true, false, true], "read in NOR");
        doc.vdom.in_runtime(|| {
            let mut mode = frame.here_of(&faced).expect("the place is kept").mode;
            mode.set(crate::Mode::Insert);
        });
        assert_eq!(families(&mut doc), [true, false, true], "typed into");
    }

    /// `Places`' rows as a document draws them, keyed by answer: a row
    /// that moves keeps its nodes, so only its place in the grid changes,
    /// and a text longer than a row shows is set only as far as it can
    /// show, cut with an ellipsis, its marks past the cut dropped.
    #[test]
    fn a_place_row_that_moves_keeps_its_nodes_and_a_long_text_is_cut() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut doc = DioxusDocument::new(
            VirtualDom::new(window),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let frame: Frame = doc.vdom.in_scope(ScopeId::APP, consume_context);
        let place = |key: &str, text: &str, detail: String, detail_marks| crate::Answer {
            text: text.to_owned(),
            key: key.to_owned(),
            shape: crate::Shape::Place {
                detail,
                detail_marks,
                word_marks: Vec::new(),
                waits: false,
                away: false,
            },
            ..Default::default()
        };
        let long = "word ".repeat(1000);
        let rows = Rc::new(std::cell::RefCell::new(vec![
            place("1", "Alpha", long.clone(), vec![0..4, 4000..4004]),
            place("2", "Beta", "short".to_owned(), Vec::new()),
        ]));
        doc.vdom.in_runtime(|| {
            let rows = rows.clone();
            frame.ask(
                crate::Prompt::new("places:", move |_| rows.borrow().clone(), |_, _, _| {})
                    .chooses_row(),
            )
        });
        // Each shown name's node, and each detail's words and marks.
        let drawn = |doc: &mut DioxusDocument| {
            doc.poll(None);
            let mut inner = doc.inner_mut();
            inner.resolve(0.0);
            let all = |selector: &str| inner.query_selector_all(selector).unwrap();
            let names: Vec<_> = all(".frame-places .frame-text")
                .into_iter()
                .map(|id| (inner.get_node(id).unwrap().text_content(), id))
                .collect();
            let details: Vec<_> = all(".frame-places .frame-detail")
                .into_iter()
                .map(|id| inner.get_node(id).unwrap().text_content())
                .collect();
            let marks = all(".frame-places .frame-detail .frame-mark").len();
            (names, details, marks)
        };
        let (names, details, marks) = drawn(&mut doc);
        let cut = &details[0];
        assert_eq!(cut.chars().count(), super::SET_CHARS + 1);
        assert!(cut.starts_with("word word") && cut.ends_with('…'), "{cut}");
        assert_eq!(marks, 1, "the mark past the cut is dropped");
        assert_eq!(details[1], "short");
        let beta = names[1].clone();
        assert_eq!(beta.0, "Beta");
        // Beta goes first; the line moving draws the rows again.
        rows.borrow_mut().reverse();
        doc.vdom.in_runtime(|| {
            let mut typed = doc
                .vdom
                .in_scope(ScopeId::APP, || use_context::<TypedLine>())
                .0;
            typed.set("b".to_owned());
        });
        let (names, _, _) = drawn(&mut doc);
        assert_eq!(names[0], beta, "Beta's name is the node it was");
    }

    /// The columns are as wide as every row needs, not only the rows
    /// shown: scrolled past the longest name, the grid still lays it out
    /// in the row that measures the columns, and with no room taken. A
    /// place whose host is away says so after its name.
    #[test]
    fn place_columns_are_measured_by_every_row() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut doc = DioxusDocument::new(
            VirtualDom::new(window),
            DocumentConfig {
                viewport: Some(Viewport::new(1300, 850, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let frame: Frame = doc.vdom.in_scope(ScopeId::APP, consume_context);
        let place = |key: usize, text: &str, detail: &str, away: bool| crate::Answer {
            text: text.to_owned(),
            key: key.to_string(),
            word: ":tide@lab".to_owned(),
            shape: crate::Shape::Place {
                detail: detail.to_owned(),
                detail_marks: Vec::new(),
                word_marks: Vec::new(),
                waits: true,
                away,
            },
            ..Default::default()
        };
        const LONGEST: &str = "Run the nightly acceptance checks on main and send me the proof.";
        let mut rows = vec![place(0, LONGEST, "", false)];
        rows.extend((1..12).map(|key| place(key, "Flaky clock", "waits · 25m", key == 11)));
        rows[3].word = ":tide@gpu-box".to_owned();
        // Nearly as long, in letters that may set wider: measured too.
        const NEARLY: &str = "Watch the WARM-UP MEMORY on gpu-box when it wakes";
        rows[2].text = NEARLY.to_owned();
        doc.vdom.in_runtime(|| {
            frame.ask(
                crate::Prompt::new("places:", move |_| rows.clone(), |_, _, _| {}).chooses_row(),
            )
        });
        let drawn = |doc: &mut DioxusDocument| {
            doc.poll(None);
            let mut inner = doc.inner_mut();
            inner.resolve(0.0);
            let all = |selector: &str| inner.query_selector_all(selector).unwrap();
            let words = |selector: &str| -> Vec<String> {
                all(selector)
                    .into_iter()
                    .map(|id| inner.get_node(id).unwrap().text_content())
                    .collect()
            };
            let measure = all(".frame-places .frame-measure-text")[0];
            let height = inner.get_client_bounding_rect(measure).unwrap().height;
            (
                words(".frame-places .frame-text"),
                words(".frame-places .frame-measure:not(.frame-measure-lead)"),
                height,
            )
        };
        let (names, _, _) = drawn(&mut doc);
        assert_eq!(names[0], LONGEST);
        for _ in 0..11 {
            doc.vdom
                .in_runtime(|| assert!(frame.take(&press(Key::Named(NamedKey::ArrowDown)))));
        }
        let (names, measured, height) = drawn(&mut doc);
        assert!(!names.contains(&LONGEST.to_owned()), "scrolled past it");
        assert_eq!(measured, [LONGEST, NEARLY, "waits · 25m", ":tide@gpu-box"]);
        assert_eq!(height, 0.0);
        assert_eq!(names.last().unwrap(), "Flaky clock away");
        assert_eq!(names[0], "Flaky clock");
    }

    /// A place's word (`local`, `:tide@lab`) starts at three quarters of
    /// the row's room however short the names before it, so it stays put
    /// across queries; only names and details longer than that push it
    /// right.
    #[test]
    fn a_place_s_word_starts_at_three_quarters_of_the_row() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut doc = DioxusDocument::new(
            VirtualDom::new(window),
            DocumentConfig {
                viewport: Some(Viewport::new(1300, 850, 1.0, ColorScheme::Dark)),
                // Words with widths: the window's own font.
                font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                    "../../rho-gui/assets/fonts/rho-font/RhoFont-Regular.ttf"
                ))),
                ..Default::default()
            },
        );
        doc.initial_build();
        let frame: Frame = doc.vdom.in_scope(ScopeId::APP, consume_context);
        let rows = Rc::new(std::cell::RefCell::new(Vec::new()));
        let place = |text: &str, detail: &str| crate::Answer {
            text: text.to_owned(),
            key: text.to_owned(),
            word: "local".to_owned(),
            shape: crate::Shape::Place {
                detail: detail.to_owned(),
                detail_marks: Vec::new(),
                word_marks: Vec::new(),
                waits: false,
                away: false,
            },
            ..Default::default()
        };
        *rows.borrow_mut() = vec![place("Clock test plan", "Per-test clocks")];
        doc.vdom.in_runtime(|| {
            let rows = rows.clone();
            frame.ask(
                crate::Prompt::new("places:", move |_| rows.borrow().clone(), |_, _, _| {})
                    .chooses_row(),
            )
        });
        // The word's left edge, and where three quarters of the room is.
        let at = |doc: &mut DioxusDocument| {
            doc.poll(None);
            let mut inner = doc.inner_mut();
            inner.resolve(0.0);
            let rect = |selector: &str| {
                let id = inner.query_selector_all(selector).unwrap()[0];
                inner.get_client_bounding_rect(id).unwrap()
            };
            let grid = rect(".frame-places");
            let word = rect(".frame-places .frame-word");
            (word.x, grid.x + 0.75 * (grid.width - 18.0))
        };
        let (word, quarter) = at(&mut doc);
        assert!(
            (word - quarter).abs() < 1.0,
            "word at {word}, not {quarter}"
        );
        let long = "Run the nightly acceptance checks on main and send me the proof. ".repeat(3);
        *rows.borrow_mut() = vec![place(&long, "waits · 25m")];
        doc.vdom.in_runtime(|| {
            let mut typed = doc
                .vdom
                .in_scope(ScopeId::APP, || use_context::<TypedLine>())
                .0;
            typed.set("r".to_owned());
        });
        let (pushed, _) = at(&mut doc);
        assert!(
            pushed > word + 20.0,
            "a long name pushes it right: {pushed}, from {word}"
        );
    }

    /// A long echo is cut short right of the notch mask, in the status
    /// bar's room, never painted over the mask.
    #[test]
    fn a_long_echo_stays_right_of_the_notch() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut doc = DioxusDocument::new(
            VirtualDom::new(window),
            DocumentConfig {
                viewport: Some(Viewport::new(1300, 850, 1.0, ColorScheme::Dark)),
                font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                    "../../rho-gui/assets/fonts/rho-font/RhoFont-Regular.ttf"
                ))),
                ..Default::default()
            },
        );
        doc.initial_build();
        let frame: Frame = doc.vdom.in_scope(ScopeId::APP, consume_context);
        doc.vdom.in_scope(ScopeId::APP, || {
            frame.echo("started: Port the ManualClock fix to tide-sim and every other place a test reads the clock")
        });
        doc.poll(None);
        let mut inner = doc.inner_mut();
        inner.resolve(0.0);
        let one = |selector: &str| {
            let id = inner.query_selector(selector).unwrap().expect(selector);
            let layout = inner.get_node(id).unwrap().final_layout();
            (layout.location.x, layout.size.width)
        };
        let (status_x, status_width) = one(".frame-status");
        let (notch_x, notch_width) = one(".frame-notch");
        assert_eq!(
            status_x,
            notch_x + notch_width,
            "the bar starts at the mask"
        );
        let (echo_x, echo_width) = one(".frame-echo");
        assert!(echo_x >= 0.0, "the echo starts inside the bar: {echo_x}");
        assert!(
            echo_x + echo_width <= status_width,
            "{echo_x} + {echo_width}"
        );
    }

    /// A row short of room, as on a phone, gives up its word and the
    /// words typed after the command before any of the command's name:
    /// never `sno…`.
    #[test]
    fn a_narrow_row_keeps_the_command_name_whole() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut doc = DioxusDocument::new(
            VirtualDom::new(window),
            DocumentConfig {
                viewport: Some(Viewport::new(390, 844, 1.0, ColorScheme::Dark)),
                // Words with widths: the window's own font.
                font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                    "../../rho-gui/assets/fonts/rho-font/RhoFont-Regular.ttf"
                ))),
                ..Default::default()
            },
        );
        doc.initial_build();
        let frame: Frame = doc.vdom.in_scope(ScopeId::APP, consume_context);
        let row = |key: &str, given: &str, word: &str| crate::Answer {
            text: "snooze thread".to_owned(),
            key: key.to_owned(),
            word: word.to_owned(),
            shape: match given {
                "" => crate::Shape::Row,
                given => crate::Shape::Given(given.to_owned()),
            },
            keys: "space s".to_owned(),
            ..Default::default()
        };
        let rows = vec![
            row(
                "long",
                "tomorrow · 09:00",
                "→ tomorrow 09:00 · Fix the flaky retry clock test in tide",
            ),
            row("bare", "", ""),
        ];
        doc.vdom.in_runtime(|| {
            frame.ask(crate::Prompt::new(":", move |_| rows.clone(), |_, _, _| {}).chooses_row())
        });
        doc.poll(None);
        let mut inner = doc.inner_mut();
        inner.resolve(0.0);
        let widths = |selector: &str| -> Vec<f32> {
            inner
                .query_selector_all(selector)
                .unwrap()
                .into_iter()
                .map(|id| inner.get_node(id).unwrap().final_layout().size.width)
                .collect()
        };
        let names = widths(".frame-answer .frame-text");
        assert!(
            names[1] > 0.0,
            "{names:?} {:?} {:?}",
            widths(".frame-prompt"),
            widths(".frame-answer")
        );
        assert_eq!(
            names[0], names[1],
            "the name is as wide as with room to spare"
        );
        let rows = widths(".frame-answer");
        let words = widths(".frame-answer .frame-word");
        assert!(
            words[0] < rows[0],
            "the word gives way: {words:?} in {rows:?}"
        );
    }

    /// A key builds again the words of only the cells whose words or marks
    /// it changed: a row that moves up as one above it goes keeps its
    /// laid-out words, and so does a cell of a row whose other cell's marks
    /// changed.
    #[test]
    fn a_key_builds_again_only_the_cells_whose_words_or_marks_changed() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let mut doc = DioxusDocument::new(
            VirtualDom::new(window),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let frame: Frame = doc.vdom.in_scope(ScopeId::APP, consume_context);
        let place = |key: &str, text: &str, marks: Vec<std::ops::Range<usize>>| crate::Answer {
            text: text.to_owned(),
            marks,
            key: key.to_owned(),
            shape: crate::Shape::Place {
                detail: format!("{text} detail"),
                detail_marks: Vec::new(),
                waits: false,
                away: false,
                word_marks: Vec::new(),
            },
            ..Default::default()
        };
        doc.vdom.in_runtime(|| {
            frame.ask(
                crate::Prompt::new(
                    "places:",
                    move |typed: &str| match typed {
                        "" => vec![
                            place("1", "Alpha", vec![0..1]),
                            place("2", "Beta", vec![0..1]),
                            place("3", "Gamma", vec![0..1]),
                        ],
                        _ => vec![
                            place("1", "Alpha", vec![0..2]),
                            place("3", "Gamma", vec![0..1]),
                        ],
                    },
                    |_, _, _| {},
                )
                .chooses_row(),
            )
        });
        // Each shown cell's words, and whether its inline layout was built
        // again: a cell's built words are marked, and a build sets them anew.
        const UNBUILT: &str = "(not built again)";
        let laid_out = |doc: &mut DioxusDocument| {
            doc.poll(None);
            let mut inner = doc.inner_mut();
            inner.resolve(0.0);
            let cells = inner
                .query_selector_all(".frame-places .frame-text, .frame-places .frame-detail")
                .unwrap();
            cells
                .into_iter()
                .map(|id| {
                    let words = inner.get_node(id).unwrap().text_content();
                    let node = inner.get_node_mut(id).unwrap();
                    let element = node.element_data_mut().unwrap();
                    let layout = element.inline_layout_data.as_mut();
                    let built = &mut layout.expect("a cell is an inline root").text;
                    let built_again = built != UNBUILT;
                    *built = UNBUILT.to_owned();
                    (words, built_again)
                })
                .collect::<std::collections::HashMap<_, _>>()
        };
        laid_out(&mut doc);
        doc.vdom.in_runtime(|| {
            let mut typed = doc
                .vdom
                .in_scope(ScopeId::APP, || use_context::<TypedLine>())
                .0;
            typed.set("al".to_owned());
        });
        let after = laid_out(&mut doc);
        let built_again = |words: &str| after[words];
        assert!(built_again("Alpha"), "its marks changed");
        assert!(!built_again("Alpha detail"));
        assert!(!built_again("Gamma"), "it only moved up");
        assert!(!built_again("Gamma detail"));
        assert!(!after.contains_key("Beta"));
    }

    /// `toggle notch mask` takes the mask off the notch and puts it back,
    /// saying which; the device keeps it for the next start.
    #[test]
    fn the_notch_mask_toggles() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (dom, frame) = open();
        let db = dom.in_scope(ScopeId::APP, || frame.db());
        let kept = |runtime: &tokio::runtime::Runtime, on: bool| {
            runtime.block_on(async {
                for _ in 0..1_000 {
                    if crate::frame::notch_mask(&db) == on {
                        return;
                    }
                    tokio::task::yield_now().await;
                }
                panic!("the mask was never kept {on}");
            })
        };
        dom.in_scope(ScopeId::APP, || {
            assert!(frame.notch_masked());
            frame.run_named(crate::frame::TOGGLE_NOTCH_MASK.name, None);
            assert!(!frame.notch_masked());
            assert_eq!(frame.echo_line().as_deref(), Some("notch mask off"));
        });
        kept(&runtime, false);
        dom.in_scope(ScopeId::APP, || {
            frame.run_named(crate::frame::TOGGLE_NOTCH_MASK.name, None);
            assert!(frame.notch_masked());
            assert_eq!(frame.echo_line().as_deref(), Some("notch mask on"));
        });
        kept(&runtime, true);
    }

    /// `stop blank clock` runs `stop blank` at the place `clock` finds,
    /// as rho-gui's inline places did, and the user stays where they are;
    /// its row shows the words apart and the place they found, once it is
    /// found apart, and `enter` before then acts there all the same. A
    /// place with nothing of the kind to act on says so.
    #[test]
    fn a_place_typed_after_a_command_is_where_it_acts() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let (a, clock) = (Address::new("blank", "a"), Address::new("blank", "clock"));
        let answers = |dom: &VirtualDom, line: &str| {
            dom.in_scope(ScopeId::APP, || {
                let asking = frame.asking().expect(": asks");
                (asking.prompt.answers)(line)
            })
        };
        // `:` and the line, and `enter` at once: on the first row the line
        // has, whatever rows were drawn.
        let enter = |dom: &VirtualDom, line: &str| {
            dom.in_scope(ScopeId::APP, || frame.commands_prompt(line));
            let drawn = answers(dom, line);
            dom.in_scope(ScopeId::APP, || {
                let asking = frame.asking().expect(": asks");
                (asking.prompt.answer)(frame, line.to_owned(), drawn.first().cloned());
            });
        };
        let before = dom.in_scope(ScopeId::APP, || frame.recent());
        assert_eq!(dom.in_scope(ScopeId::APP, || frame.here()), Some(a.clone()));
        // Typed faster than `clock` is found: the command said whole is
        // the row, still finding where.
        dom.in_scope(ScopeId::APP, || frame.commands_prompt("stop blank clock"));
        let finding = answers(&dom, "stop blank clock");
        assert_eq!(
            (finding[0].text.as_str(), finding[0].word.as_str()),
            ("stop blank", "finding…")
        );
        // Once found, the prompt is drawn again with it.
        for _ in 0..20 {
            runtime.block_on(async {
                let wait = dom.wait_for_work();
                let _ = tokio::time::timeout(std::time::Duration::from_millis(50), wait).await;
            });
            dom.render_immediate_to_vec();
            if answers(&dom, "stop blank clock")[0].word != "finding…" {
                break;
            }
        }
        let found = answers(&dom, "stop blank clock");
        assert_eq!(found[0].text, "stop blank");
        assert_eq!(found[0].shape, crate::Shape::Given("clock".into()));
        assert_eq!(found[0].word, "Flaky clock test · tide");
        enter(&dom, "stop blank clock");
        // There, the place is its own card.
        assert_eq!(
            STOPPED.take(),
            [(Some(clock.clone()), crate::CardHere::Itself)]
        );
        assert_eq!(
            dom.in_scope(ScopeId::APP, || frame.here()),
            Some(a.clone()),
            "the user stays"
        );
        assert_eq!(dom.in_scope(ScopeId::APP, || frame.recent()), before);
        // Without words after it, it acts on the place in view.
        enter(&dom, "stop blank");
        assert_eq!(STOPPED.take(), [(Some(a.clone()), crate::CardHere::None)]);
        // Words that find no place act nowhere, and say so: never on the
        // place in view.
        enter(&dom, "stop blank zzz");
        assert!(STOPPED.take().is_empty());
        assert_eq!(
            dom.in_scope(ScopeId::APP, || frame.echo_line()).as_deref(),
            Some("stop blank: no place matches zzz")
        );
        // The command there has nothing to act on.
        enter(&dom, "stop blank bare");
        assert!(STOPPED.take().is_empty());
        assert_eq!(
            dom.in_scope(ScopeId::APP, || frame.echo_line()).as_deref(),
            Some("stop blank: nothing to act on at Bare room")
        );
        assert_eq!(dom.in_scope(ScopeId::APP, || frame.here()), Some(a.clone()));
    }

    /// A screen that reads whether a prompt is open is drawn again as it
    /// opens and as it closes, not for each key typed in it nor as its
    /// answers come in: a thread is not drawn again as `Places` is typed.
    #[test]
    fn a_screen_is_not_drawn_again_as_a_prompt_is_typed_in() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        // Until no work is left: a memo moves what reads it on the poll
        // after it was told.
        let settle = |dom: &mut VirtualDom| {
            for _ in 0..3 {
                runtime.block_on(async {
                    let wait = dom.wait_for_work();
                    let _ = tokio::time::timeout(std::time::Duration::from_millis(20), wait).await;
                });
                dom.render_immediate_to_vec();
            }
        };
        let take = |dom: &VirtualDom, key: Rc<KeyboardData>| dom.in_runtime(|| frame.take(&key));
        // The window opens asking whether to pair: that prompt closed.
        take(&dom, press(Key::Named(NamedKey::Escape)));
        settle(&mut dom);
        assert!(!dom.in_runtime(|| frame.is_asking()));
        let drawn = DRAWN.get();
        assert!(drawn > 0, "the blank in view is drawn");
        dom.in_runtime(|| frame.ask(crate::Prompt::new("words:", |_| Vec::new(), |_, _, _| {})));
        settle(&mut dom);
        assert_eq!(DRAWN.get(), drawn + 1, "opened");
        for letter in ["a", "b", "c"] {
            take(&dom, press(Key::Character(letter.into())));
            settle(&mut dom);
        }
        dom.in_runtime(|| frame.answers_moved());
        settle(&mut dom);
        assert_eq!(dom.in_runtime(|| frame.line()), "abc");
        assert_eq!(DRAWN.get(), drawn + 1, "typed in");
        take(&dom, press(Key::Named(NamedKey::Escape)));
        settle(&mut dom);
        assert_eq!(DRAWN.get(), drawn + 2, "closed");
    }

    /// A key typed into a prompt draws the prompt again, and not the
    /// window around it: its screens, the status bar.
    #[test]
    fn the_window_is_not_drawn_again_as_a_prompt_is_typed_in() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let settle = |dom: &mut VirtualDom| {
            for _ in 0..3 {
                runtime.block_on(async {
                    let wait = dom.wait_for_work();
                    let _ = tokio::time::timeout(std::time::Duration::from_millis(20), wait).await;
                });
                dom.render_immediate_to_vec();
            }
        };
        let take = |dom: &VirtualDom, key: Rc<KeyboardData>| dom.in_runtime(|| frame.take(&key));
        take(&dom, press(Key::Named(NamedKey::Escape)));
        settle(&mut dom);
        dom.in_runtime(|| frame.ask(crate::Prompt::new("words:", |_| Vec::new(), |_, _, _| {})));
        settle(&mut dom);
        let (window, prompt) = (WINDOW_DRAWN.get(), PROMPT_DRAWN.get());
        for letter in ["a", "b", "c"] {
            take(&dom, press(Key::Character(letter.into())));
            settle(&mut dom);
        }
        assert_eq!(WINDOW_DRAWN.get(), window, "the window is not drawn again");
        assert!(
            PROMPT_DRAWN.get() >= prompt + 3,
            "the prompt is, for each key"
        );
        take(&dom, press(Key::Named(NamedKey::Escape)));
        settle(&mut dom);
        assert!(
            WINDOW_DRAWN.get() > window,
            "closing the prompt draws the window"
        );
    }

    /// The frame keeps a prompt's own keys and hands its line the rest;
    /// whatever changes the line, a key or a paste after it, chooses the
    /// first answer again and tells the prompt.
    #[test]
    fn a_prompt_hands_its_line_every_key_but_its_own() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let told = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let answered = Rc::new(std::cell::RefCell::new(None::<String>));
        dom.in_runtime(|| {
            let (told, answered) = (told.clone(), answered.clone());
            let rows = |_: &str| {
                ["x", "y"]
                    .map(|text| crate::Answer {
                        text: text.to_owned(),
                        ..Default::default()
                    })
                    .to_vec()
            };
            frame.ask(
                crate::Prompt::new("words:", rows, move |_, line, answer| {
                    *answered.borrow_mut() = Some(format!("{line} {}", answer.unwrap().text));
                })
                .on_typed(move |_, line| told.borrow_mut().push(line.to_owned()))
                .line("ab"),
            )
        });
        let take =
            |dom: &VirtualDom, key: Rc<KeyboardData>| dom.in_runtime(|| assert!(frame.take(&key)));
        let chosen = |dom: &VirtualDom| dom.in_runtime(|| frame.asking().map(|open| open.chosen));
        take(&dom, press(Key::Named(NamedKey::ArrowDown)));
        assert_eq!(chosen(&dom), Some(1));
        take(&dom, press(Key::Character("c".into())));
        assert_eq!(dom.in_runtime(|| frame.line()), "abc");
        assert_eq!(
            chosen(&dom),
            Some(0),
            "a key that edits chooses the first again"
        );
        // The window's close is the prompt's, and no edit of the line.
        take(
            &dom,
            chord(
                Key::Named(NamedKey::Backspace),
                Modifiers::CONTROL | Modifiers::SHIFT,
            ),
        );
        assert_eq!(dom.in_runtime(|| frame.line()), "abc");
        assert!(dom.in_runtime(|| frame.is_asking()));
        // A paste comes back after its key.
        let settle = |dom: &mut VirtualDom| {
            runtime.block_on(async {
                let wait = dom.wait_for_work();
                let _ = tokio::time::timeout(std::time::Duration::from_millis(50), wait).await;
            });
            dom.render_immediate_to_vec();
        };
        settle(&mut dom);
        take(&dom, press(Key::Named(NamedKey::ArrowDown)));
        dom.in_runtime(|| {
            let mut typed = dom.in_scope(ScopeId::APP, || use_context::<TypedLine>()).0;
            typed.set("abc pasted".to_owned());
        });
        settle(&mut dom);
        settle(&mut dom);
        assert_eq!(chosen(&dom), Some(0));
        assert_eq!(*told.borrow(), ["ab", "abc", "abc pasted"]);
        take(&dom, press(Key::Named(NamedKey::Enter)));
        assert_eq!(answered.borrow().as_deref(), Some("abc pasted x"));
    }

    /// `enter` on a prompt that picks rows, while none answers yet and more
    /// may come in (`searching…`), waits for the first to come rather than
    /// find none; once none can, it finds none.
    #[test]
    fn enter_while_searching_waits_for_the_first_row() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (dom, frame) = open();
        let rows = Rc::new(std::cell::RefCell::new(Vec::<crate::Answer>::new()));
        let searching = Rc::new(std::cell::Cell::new(true));
        let answered = Rc::new(std::cell::RefCell::new(Vec::<Option<String>>::new()));
        dom.in_runtime(|| {
            let (rows, searching, answered) = (rows.clone(), searching.clone(), answered.clone());
            frame.ask(
                crate::Prompt::new(
                    "places:",
                    move |_| rows.borrow().clone(),
                    move |_, _, answer| answered.borrow_mut().push(answer.map(|row| row.text)),
                )
                .chooses_row()
                .searching(move || searching.get())
                .line("clock"),
            )
        });
        let take =
            |dom: &VirtualDom, key: Rc<KeyboardData>| dom.in_runtime(|| assert!(frame.take(&key)));
        take(&dom, press(Key::Named(NamedKey::Enter)));
        assert!(answered.borrow().is_empty(), "no row yet: it waits");
        assert!(dom.in_runtime(|| frame.is_asking()));
        dom.in_runtime(|| frame.answers_moved());
        assert!(answered.borrow().is_empty(), "still searching");
        rows.borrow_mut().push(crate::Answer {
            text: "Clock check".to_owned(),
            ..Default::default()
        });
        dom.in_runtime(|| frame.answers_moved());
        assert_eq!(*answered.borrow(), [Some("Clock check".to_owned())]);
        assert!(!dom.in_runtime(|| frame.is_asking()));

        // Nothing came, and nothing more can: no match.
        rows.borrow_mut().clear();
        dom.in_runtime(|| {
            let (rows, searching, answered) = (rows.clone(), searching.clone(), answered.clone());
            frame.ask(
                crate::Prompt::new(
                    "places:",
                    move |_| rows.borrow().clone(),
                    move |_, _, answer| answered.borrow_mut().push(answer.map(|row| row.text)),
                )
                .chooses_row()
                .searching(move || searching.get())
                .line("kelp"),
            )
        });
        take(&dom, press(Key::Named(NamedKey::Enter)));
        searching.set(false);
        dom.in_runtime(|| frame.answers_moved());
        assert_eq!(answered.borrow().last(), Some(&None));
    }

    /// The window on `blank:strip` in front of `blank:a`, its screens
    /// drawn and the first start's pairing prompt gone.
    fn on_strip() -> (tokio::runtime::Runtime, VirtualDom, Frame) {
        let runtime = runtime();
        let (mut dom, frame) = {
            let _entered = runtime.enter();
            open()
        };
        {
            let _entered = runtime.enter();
            dom.in_runtime(|| frame.open(Address::new("blank", "strip")));
            dom.render_immediate_to_vec();
            dom.render_immediate_to_vec();
            dom.in_runtime(|| frame.take(&press(Key::Named(NamedKey::Escape))));
        }
        (runtime, dom, frame)
    }

    fn alt(letter: &str) -> Rc<KeyboardData> {
        chord(Key::Character(letter.to_owned()), Modifiers::ALT)
    }

    /// `alt-l` from the thread's draft in `INS` lands on its first pane in
    /// `NOR`, which is the screen in view and its thread's: the mode word,
    /// the verdicts and the place are the pane's and the thread's.
    #[test]
    fn alt_l_from_typing_on_the_column_lands_on_the_pane_in_nor() {
        let (runtime, mut dom, frame) = on_strip();
        let _entered = runtime.enter();
        let (strip, pane) = (
            Address::new("blank", "strip"),
            Address::new("blank", "pane-1"),
        );
        dom.in_runtime(|| {
            assert!(frame.take(&press(Key::Character("i".into()))));
            assert_eq!(frame.mode(), crate::Mode::Insert, "writing in the column");
            assert!(frame.take(&alt("l")));
        });
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            assert_eq!(frame.in_view(), Some(pane.clone()));
            assert_eq!(
                frame.here(),
                Some(strip.clone()),
                "commands act on the thread"
            );
            assert_eq!(frame.mode(), crate::Mode::Normal, "arrived in NOR");
            assert_eq!(frame.card_here(), crate::CardHere::Attached);
            let here = frame.here_of(&pane).expect("the pane's screen is kept");
            assert!(here.shown());
            assert!(
                !frame.here_of(&strip).unwrap().shown(),
                "the column is hidden"
            );
            // On to the second, and no further: the strip ends there.
            frame.take(&alt("l"));
            frame.take(&alt("l"));
            assert_eq!(frame.in_view(), Some(Address::new("blank", "pane-2")));
        });
    }

    /// Typing live into a pane, `alt-h` is the window's and slides back
    /// along the strip to the column, which is as it was left; the guest
    /// never hears it. At the column it goes no further.
    #[test]
    fn alt_h_from_a_live_guest_returns_to_the_column() {
        let (runtime, mut dom, frame) = on_strip();
        let _entered = runtime.enter();
        let strip = Address::new("blank", "strip");
        dom.in_runtime(|| {
            frame.take(&alt("l"));
        });
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            frame.take(&press(Key::Character("i".into())));
            assert_eq!(frame.mode(), crate::Mode::Insert, "typing into the guest");
            assert!(frame.take(&alt("h")));
            assert_eq!(frame.in_view(), Some(strip.clone()));
            assert_eq!(frame.card_here(), crate::CardHere::None);
            assert!(frame.take(&alt("h")));
            assert_eq!(
                frame.in_view(),
                Some(strip.clone()),
                "the column is the left end"
            );
        });
    }

    /// A pane slid away from stays mounted, the same screen, so a
    /// terminal keeps its scrollback and its attachment: `alt-h` to the
    /// column, the desk and back, and `alt-l` lands on it as it was. `q`
    /// on it lets its screen go.
    #[test]
    fn a_pane_slid_away_from_stays_mounted_until_closed() {
        let (runtime, mut dom, frame) = on_strip();
        let _entered = runtime.enter();
        let (a, strip, pane) = (
            Address::new("blank", "a"),
            Address::new("blank", "strip"),
            Address::new("blank", "pane-1"),
        );
        dom.in_runtime(|| {
            frame.take(&alt("l"));
        });
        dom.render_immediate_to_vec();
        let first = dom.in_runtime(|| frame.here_of(&pane).expect("in view").serial);
        dom.in_runtime(|| {
            frame.take(&alt("h"));
            assert_eq!(frame.in_view(), Some(strip.clone()));
            frame.open(a.clone());
            assert!(
                frame.kept().iter().any(|(kept, _)| *kept == pane),
                "kept with its place"
            );
            frame.open(strip.clone());
            frame.take(&alt("l"));
            assert_eq!(frame.in_view(), Some(pane.clone()));
        });
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            assert_eq!(
                frame.here_of(&pane).map(|here| here.serial),
                Some(first),
                "the same screen, never made again"
            );
            assert!(frame.take(&press(Key::Character("q".into()))));
            assert_eq!(frame.in_view(), Some(strip.clone()));
            assert!(frame.here_of(&pane).is_none(), "closed, it is let go");
        });
    }

    /// `q` on a pane shows its thread's column, never the place before
    /// the thread; the pane is no place of its own, so `Places` and the
    /// places kept for the next start never hold it, and a place left on
    /// a pane comes back on its column.
    #[test]
    fn q_on_a_pane_returns_to_the_column_and_panes_are_no_places() {
        let (runtime, dom, frame) = on_strip();
        let _entered = runtime.enter();
        let (a, strip, pane) = (
            Address::new("blank", "a"),
            Address::new("blank", "strip"),
            Address::new("blank", "pane-2"),
        );
        dom.in_runtime(|| {
            frame.open_pane(strip.clone(), pane.clone());
            assert_eq!(frame.in_view(), Some(pane.clone()));
            assert_eq!(frame.recent(), [strip.clone(), a.clone()]);
            assert!(frame.take(&press(Key::Character("q".into()))));
            assert_eq!(frame.in_view(), Some(strip.clone()));
            assert_eq!(frame.recent(), [strip.clone(), a.clone()], "nothing closed");
            frame.open_pane(strip.clone(), pane.clone());
            frame.open(a.clone());
            assert_eq!(frame.recent(), [a.clone(), strip.clone()]);
            frame.open(strip.clone());
            assert_eq!(frame.in_view(), Some(strip.clone()), "back on the column");
        });
    }

    /// A pane its thread never lists, as a workset's log is (`open log`),
    /// opens on the thread's strip all the same, is the thread's for the
    /// verdicts, and `q` shows the column; the strip's `alt-l` order from
    /// the column never reaches it. It sits just beside the column:
    /// `alt-h` from it goes to the column, `alt-l` to the first pane
    /// listed, or nowhere when none is.
    #[test]
    fn an_unlisted_pane_is_out_of_the_strip_order() {
        let (runtime, mut dom, frame) = on_strip();
        let _entered = runtime.enter();
        let (strip, log) = (
            Address::new("blank", "strip"),
            Address::new("blank", "pane-log"),
        );
        let (a, bare_log) = (Address::new("blank", "a"), Address::new("blank", "pane-x"));
        dom.in_runtime(|| {
            frame.open_pane(strip.clone(), log.clone());
            assert_eq!(frame.in_view(), Some(log.clone()));
            assert_eq!(frame.here(), Some(strip.clone()));
            assert_eq!(frame.card_here(), crate::CardHere::Attached);
            assert!(!frame.recent().contains(&log), "no place of its own");
            assert!(frame.take(&press(Key::Character("q".into()))));
            assert_eq!(frame.in_view(), Some(strip.clone()), "back to the column");
        });
        dom.render_immediate_to_vec();
        dom.in_runtime(|| {
            for _ in 0..4 {
                frame.take(&alt("l"));
                assert_ne!(frame.in_view(), Some(log.clone()), "out of the order");
            }
            assert_eq!(frame.in_view(), Some(Address::new("blank", "pane-2")));
            // From the log, `alt-h` is the column, not the last pane.
            frame.open_pane(strip.clone(), log.clone());
            assert!(frame.take(&alt("h")));
            assert_eq!(frame.in_view(), Some(strip.clone()));
            // And `alt-l` is the first pane listed.
            frame.open_pane(strip.clone(), log.clone());
            assert!(frame.take(&alt("l")));
            assert_eq!(frame.in_view(), Some(Address::new("blank", "pane-1")));
            // On a place that lists none, `alt-l` stays on the log.
            frame.open_pane(a.clone(), bare_log.clone());
            assert!(frame.take(&alt("l")));
            assert_eq!(frame.in_view(), Some(bare_log.clone()));
            assert!(frame.take(&alt("h")));
            assert_eq!(frame.in_view(), Some(a.clone()));
        });
    }

    /// A pane its strip no longer lists, as a terminal that exited is
    /// not, is made afresh when it is opened again, even while in view:
    /// `open terminal` after `exit` starts a live terminal rather than
    /// showing the ended one (`agents.Terminal`). A listed pane opened
    /// again is the same screen.
    #[test]
    fn an_unlisted_pane_opened_again_is_made_afresh() {
        let (runtime, mut dom, frame) = on_strip();
        let _entered = runtime.enter();
        let (strip, ended, listed) = (
            Address::new("blank", "strip"),
            Address::new("blank", "pane-ended"),
            Address::new("blank", "pane-1"),
        );
        let mut serial = |pane: &Address| {
            let serial = dom.in_runtime(|| {
                frame.open_pane(strip.clone(), pane.clone());
                assert_eq!(frame.in_view().as_ref(), Some(pane));
                frame.here_of(pane).map(|here| here.serial)
            });
            dom.render_immediate_to_vec();
            serial.expect("the pane in view is kept")
        };
        let first = serial(&ended);
        assert_ne!(serial(&ended), first, "made again");
        let first = serial(&listed);
        assert_eq!(serial(&listed), first, "the same screen");
    }

    /// From a pane, commands act on its thread, which is unambiguous
    /// there (`window.commands are global`): `stop blank` names and stops
    /// the column's place, not the pane in view.
    #[test]
    fn commands_on_a_pane_act_on_its_thread() {
        let (runtime, dom, frame) = on_strip();
        let _entered = runtime.enter();
        let (strip, pane) = (
            Address::new("blank", "strip"),
            Address::new("blank", "pane-1"),
        );
        dom.in_runtime(|| {
            frame.take(&alt("l"));
            assert_eq!(frame.in_view(), Some(pane.clone()));
            let stop = frame
                .commands()
                .into_iter()
                .find(|command| command.spelling.name == STOP_BLANK.name)
                .expect("stop blank lists");
            assert_eq!(stop.target, Some(crate::Target::Here(strip.to_string())));
            frame.run_named(STOP_BLANK.name, None);
        });
        assert_eq!(
            STOPPED.take(),
            [(Some(strip.clone()), crate::CardHere::Attached)]
        );
        dom.in_runtime(|| assert_eq!(frame.in_view(), Some(pane), "the user stays"));
    }

    /// The strip's edge says how many panes are beside the column in view,
    /// and nothing on a pane or a place with none.
    #[test]
    fn the_column_s_edge_counts_its_panes() {
        let (runtime, mut dom, frame) = on_strip();
        let _entered = runtime.enter();
        dom.in_runtime(|| assert_eq!(frame.beside(), 2));
        dom.in_runtime(|| {
            frame.take(&alt("l"));
            assert_eq!(frame.beside(), 0);
            frame.open(Address::new("blank", "a"));
            assert_eq!(frame.beside(), 0);
        });
        dom.render_immediate_to_vec();
    }

    /// Keys typed in `NOR` while the screen still acts on the ones before
    /// them wait, frame keys too, and land in order once it is done: a
    /// letter after `i` is typed, not taken as a `NOR` key, and one after
    /// a key that keeps the screen busy waits again.
    #[test]
    fn keys_typed_while_the_screen_acts_land_in_order() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        dom.in_runtime(|| frame.open(Address::new("blank", "busy")));
        // The place, then its screen.
        dom.render_immediate_to_vec();
        dom.render_immediate_to_vec();
        let Busy(mut busy) = dom.in_scope(ScopeId::APP, consume_context);
        // The pairing prompt a first start opens goes.
        dom.in_runtime(|| frame.take(&press(Key::Named(NamedKey::Escape))));
        let taken = || TAKEN.with(|taken| taken.borrow().clone());
        let letter = |letter: &str| Key::Character(letter.to_owned());
        let (normal, insert) = (crate::Mode::Normal, crate::Mode::Insert);
        dom.in_runtime(|| {
            busy.set(true);
            for key in [
                letter("g"),
                letter("x"),
                letter("i"),
                letter("b"),
                Key::Named(NamedKey::Escape),
                letter("c"),
            ] {
                assert!(frame.take(&press(key)));
            }
        });
        dom.render_immediate_to_vec();
        assert_eq!(taken(), []);

        // Done: `g` lands, and keeps it busy again.
        dom.in_runtime(|| busy.set(false));
        dom.render_immediate_to_vec();
        assert_eq!(taken(), [("g".to_owned(), normal)]);

        // Done again: the rest land as typed, `escape` back to `NOR`.
        dom.in_runtime(|| busy.set(false));
        dom.render_immediate_to_vec();
        assert_eq!(
            taken(),
            [
                ("g".to_owned(), normal),
                ("x".to_owned(), normal),
                ("i".to_owned(), normal),
                ("b".to_owned(), insert),
                ("c".to_owned(), normal),
            ]
        );
        // Nothing waits: a key goes straight to the screen.
        dom.in_runtime(|| assert!(frame.take(&press(letter("d")))));
        assert_eq!(taken().last(), Some(&("d".to_owned(), normal)));
    }

    /// In `MOCK` the window's `NOR` keys are the mock's: `tab` opens no
    /// desk, `q` closes nothing, `:` and `space` open no prompt, and the
    /// word reads `MOCK`; one `escape` goes straight to `NOR`.
    #[test]
    fn a_mock_keeps_the_keys_until_one_escape_gives_nor() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let busy = Address::new("blank", "busy");
        dom.in_runtime(|| frame.open(busy.clone()));
        dom.render_immediate_to_vec();
        dom.render_immediate_to_vec();
        // The pairing prompt a first start opens goes.
        dom.in_runtime(|| frame.take(&press(Key::Named(NamedKey::Escape))));
        let taken = || TAKEN.with(|taken| taken.borrow().clone());
        let mock = crate::Mode::Mock;
        dom.in_runtime(|| {
            let mut mode = frame.here_of(&busy).expect("the place is kept").mode;
            mode.set(mock);
            assert_eq!((frame.mode(), frame.mode_word()), (mock, "MOCK"));
            assert_eq!(
                crate::view::mode_class(frame.mode()),
                "frame-mode frame-mock"
            );
            frame.take(&press(Key::Named(NamedKey::Tab)));
            frame.take(&chord(Key::Named(NamedKey::Tab), Modifiers::SHIFT));
            for letter in ["q", ":", " ", "j"] {
                frame.take(&press(Key::Character(letter.into())));
            }
            assert_eq!(frame.here(), Some(busy.clone()), "no desk, nothing closed");
            assert!(!frame.is_asking(), "no prompt");
            assert_eq!(frame.mode(), mock);
            frame.take(&press(Key::Named(NamedKey::Escape)));
            assert_eq!(
                (frame.mode(), frame.mode_word()),
                (crate::Mode::Normal, "NOR")
            );
        });
        let letters: Vec<_> = ["q", ":", " ", "j"]
            .into_iter()
            .map(|letter| (letter.to_owned(), mock))
            .collect();
        assert_eq!(taken(), letters);
    }

    /// The key after an editor asked for it whole is the screen's, or the
    /// line's: `:` and `q` after a `NOR` key that waits, `escape` after
    /// `ctrl-v`. Out of the mode it was asked in, it is the frame's again.
    #[test]
    fn a_key_an_editor_waits_for_is_none_of_the_frame_s() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let busy = Address::new("blank", "busy");
        dom.in_runtime(|| frame.open(busy.clone()));
        dom.render_immediate_to_vec();
        dom.render_immediate_to_vec();
        // The pairing prompt a first start opens goes.
        dom.in_runtime(|| frame.take(&press(Key::Named(NamedKey::Escape))));
        let next_key = dom.in_scope(ScopeId::APP, crate::NextKey::of_window);
        let taken = || TAKEN.with(|taken| taken.borrow().clone());
        let letter = |letter: &str| press(Key::Character(letter.to_owned()));
        let (normal, insert) = (crate::Mode::Normal, crate::Mode::Insert);
        let mode = |dom: &VirtualDom| dom.in_runtime(|| frame.mode());
        dom.in_runtime(|| {
            next_key.set(crate::Next::Awaited);
            assert!(frame.take(&letter(":")));
            assert!(!frame.is_asking(), "no prompt");
            assert!(frame.take(&letter("q")));
            assert_eq!(frame.here(), Some(busy.clone()), "nothing closed");
        });
        assert_eq!(
            taken(),
            [(":".to_owned(), normal), ("q".to_owned(), normal)]
        );
        // `ctrl-v` in `INS`: `escape` stays in `INS`.
        dom.in_runtime(|| {
            frame.take(&letter("i"));
            next_key.set(crate::Next::Literal);
            frame.take(&press(Key::Named(NamedKey::Escape)));
        });
        assert_eq!(mode(&dom), insert);
        // `ctrl-r` in `INS`: `escape` only stops it, in `INS`.
        dom.in_runtime(|| {
            next_key.set(crate::Next::Register);
            frame.take(&press(Key::Named(NamedKey::Escape)));
        });
        assert_eq!(mode(&dom), insert);
        // Back in `NOR` some other way, a `ctrl-v` left over is spent.
        dom.in_runtime(|| {
            next_key.set(crate::Next::Any);
            frame.take(&press(Key::Named(NamedKey::Escape)));
            next_key.set(crate::Next::Literal);
            frame.take(&letter(":"));
            assert!(frame.is_asking(), "`:` is the frame's again");
        });
        assert_eq!(mode(&dom), normal);
        assert_eq!(next_key.get(), crate::Next::Any);
        // In a prompt, `escape` after the line's `ctrl-v` is the line's.
        dom.in_runtime(|| {
            next_key.set(crate::Next::Literal);
            frame.take(&press(Key::Named(NamedKey::Escape)));
            assert!(frame.is_asking(), "the prompt stays");
            next_key.set(crate::Next::Any);
            frame.take(&press(Key::Named(NamedKey::Escape)));
            assert!(!frame.is_asking());
        });
    }

    /// `:` lists the places only once words after a command that takes
    /// one ask for them: a `:` with none never waits on the listing.
    #[test]
    fn colon_lists_the_places_only_once_words_name_one() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (dom, frame) = open();
        let answers = |dom: &VirtualDom, line: &str| {
            dom.in_scope(ScopeId::APP, || {
                (frame.asking().expect(": asks").prompt.answers)(line)
            })
        };
        let asked = ASKED.get();
        dom.in_scope(ScopeId::APP, || frame.commands_prompt("stop blank"));
        assert_eq!(answers(&dom, "stop blank")[0].text, "stop blank");
        assert_eq!(
            ASKED.get(),
            asked,
            "no words name a place: nothing is listed"
        );
        let _ = answers(&dom, "stop blank clock");
        assert_eq!(
            ASKED.get(),
            asked + 1,
            "words name a place: the places are listed"
        );
    }

    /// A long listing is taken in while the window is idle, in slices
    /// rather than at once, so that opening `:` with a place in it asks
    /// only for what moved since.
    #[test]
    fn a_long_listing_is_taken_in_while_idle() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let idle = |dom: &mut VirtualDom| {
            runtime.block_on(async {
                let wait = dom.wait_for_work();
                let _ = tokio::time::timeout(std::time::Duration::from_millis(20), wait).await;
            });
            dom.render_immediate_to_vec();
        };
        PIECES.set(50);
        dom.in_scope(ScopeId::APP, || frame.places_moved());
        idle(&mut dom);
        let first = HANDED.get();
        assert!(first >= 1 && first < 50, "one slice took {first} pieces");
        for _ in 0..500 {
            if PIECES.get() == 0 {
                break;
            }
            idle(&mut dom);
        }
        assert_eq!(PIECES.get(), 0, "every piece is taken while idle");
        idle(&mut dom);
        let asked = ASKED.get();
        dom.in_scope(ScopeId::APP, || {
            frame.commands_prompt("stop blank piece 50")
        });
        let mut found = Vec::new();
        for _ in 0..20 {
            found = dom.in_scope(ScopeId::APP, || {
                (frame.asking().expect(": asks").prompt.answers)("stop blank piece 50")
            });
            if found.first().is_some_and(|row| row.word != "finding…") {
                break;
            }
            idle(&mut dom);
        }
        assert_eq!(found[0].word, "Piece 50");
        assert_eq!(ASKED.get(), asked + 1, "the open asks once, for what moved");
    }

    /// `Places` lists what waits as the hand is now: the hand that moved
    /// is dealt again while the window is idle, and an open that comes
    /// before that deals it then.
    /// `muted:` and `snoozed:` find the places the marks say the user
    /// muted and snoozed, as the marks are when `Places` opens: a snooze
    /// that is over, or a mute taken back, finds nothing. `skipped:`
    /// finds what the hand says a skip holds out of the deal now.
    #[test]
    fn places_finds_what_the_user_muted_snoozed_and_skipped() {
        use rho_dealer::facts::{Device, Entry, Fact};
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let mark = |dom: &VirtualDom, minutes_ago: i64, fact: Fact| {
            let at = jiff::Timestamp::now() - jiff::SignedDuration::from_mins(minutes_ago);
            let entry = Entry {
                device: Device([7; 16]),
                at: at.to_zoned(jiff::tz::TimeZone::UTC),
                fact,
            };
            dom.in_runtime(|| frame.attention().write().marks.apply([entry]));
        };
        // What `words` find once scored, on another thread, or nothing.
        let found = |dom: &mut VirtualDom, words: &str| {
            dom.in_scope(ScopeId::APP, || {
                frame.places();
                crate::Line::start(&use_context::<TypedLine>(), words);
            });
            let mut found = Vec::new();
            for _ in 0..20 {
                found = dom.in_scope(ScopeId::APP, || {
                    (frame.asking().expect("places asks").prompt.answers)(words)
                });
                if !found.is_empty() {
                    break;
                }
                runtime.block_on(async {
                    let wait = dom.wait_for_work();
                    let _ = tokio::time::timeout(std::time::Duration::from_millis(20), wait).await;
                });
                dom.render_immediate_to_vec();
            }
            dom.in_runtime(|| frame.take(&press(Key::Named(NamedKey::Escape))));
            found.into_iter().map(|row| row.text).collect::<Vec<_>>()
        };
        let (clock, bare) = (
            Address::new("blank", "clock"),
            Address::new("blank", "bare"),
        );
        let hour = rho_dealer::Until::In(jiff::SignedDuration::from_hours(1));
        mark(
            &dom,
            3,
            Fact::Mute {
                node: clock.clone(),
            },
        );
        mark(
            &dom,
            2,
            Fact::Snooze {
                node: bare.clone(),
                until: hour.clone(),
            },
        );
        assert_eq!(found(&mut dom, "muted:"), ["Flaky clock test"]);
        assert_eq!(found(&mut dom, "snoozed:"), ["Bare room"]);
        // Unmuted, then snoozed for half a minute a minute ago.
        mark(
            &dom,
            2,
            Fact::Unmute {
                node: clock.clone(),
            },
        );
        let half_minute = rho_dealer::Until::In(jiff::SignedDuration::from_secs(30));
        mark(
            &dom,
            1,
            Fact::Snooze {
                node: clock,
                until: half_minute,
            },
        );
        assert!(found(&mut dom, "muted:").is_empty());
        assert_eq!(found(&mut dom, "snoozed:"), ["Bare room"]);
        let mut hand = HAND.get().expect("the hand is published");
        dom.in_runtime(|| {
            hand.set(rho_dealer::Hand {
                skipped: vec![bare.clone()],
                ..Default::default()
            })
        });
        assert_eq!(found(&mut dom, "skipped:"), ["Bare room"]);
        dom.in_runtime(|| hand.set(rho_dealer::Hand::default()));
        assert!(
            found(&mut dom, "skipped:").is_empty(),
            "a skip the deal no longer holds finds nothing"
        );
    }

    #[test]
    fn places_lists_what_waits_as_the_hand_is_now() {
        let runtime = runtime();
        let _entered = runtime.enter();
        let (mut dom, frame) = open();
        let idle = |dom: &mut VirtualDom| {
            for _ in 0..5 {
                runtime.block_on(async {
                    let wait = dom.wait_for_work();
                    let _ = tokio::time::timeout(std::time::Duration::from_millis(20), wait).await;
                });
                dom.render_immediate_to_vec();
            }
        };
        let card = |key: &str, title: &str| {
            let mut claim = rho_dealer::Claim::new(
                Address::new("blank", key),
                rho_dealer::curve::Curve::Waiting {
                    head_start: 1.0,
                    since: jiff::Timestamp::now(),
                },
                rho_dealer::rank::CardKind::Waits,
                "",
            );
            claim.title = title.to_owned();
            rho_dealer::Card::new(std::sync::Arc::new(claim), 1., jiff::Timestamp::now())
        };
        let mut hand = HAND.get().expect("the hand is published");
        let blank = |dom: &mut VirtualDom| {
            let rows = dom.in_scope(ScopeId::APP, || {
                frame.places();
                (frame.asking().expect("places asks").prompt.answers)("")
            });
            dom.in_runtime(|| frame.take(&press(Key::Named(NamedKey::Escape))));
            rows.into_iter().map(|row| row.text).collect::<Vec<_>>()
        };
        dom.in_runtime(|| {
            hand.set(rho_dealer::Hand::of(
                vec![card("clock", "Clock card"), card("gone", "Gone card")],
                None,
            ))
        });
        idle(&mut dom);
        assert_eq!(
            blank(&mut dom),
            ["Flaky clock test", "Gone card"],
            "a place no system lists is listed by its card"
        );
        // Opened again at once, before the window was idle.
        dom.in_runtime(|| hand.set(rho_dealer::Hand::of(vec![card("bare", "Bare card")], None)));
        assert_eq!(blank(&mut dom), ["Bare room"]);
        // The hand moving deals it again, and asks no system what it
        // finds: none of them moved.
        idle(&mut dom);
        let asked = ASKED.get();
        dom.in_runtime(|| {
            hand.set(rho_dealer::Hand::of(
                vec![card("clock", "Clock card")],
                None,
            ))
        });
        idle(&mut dom);
        assert_eq!(ASKED.get(), asked, "a hand move asks no system");
        assert_eq!(blank(&mut dom), ["Flaky clock test"]);
    }
}
