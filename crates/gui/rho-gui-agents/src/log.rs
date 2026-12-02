//! A workset's raw log (`agents.screen Log`): one monospace line per
//! event, `time · agent · kind · summary`, opened with `open log` as a pane
//! on the strip of the thread it works for, never a place of its own. The
//! lines are the client's ([`rho_agents_client::log`]); this screen moves a
//! cursor over them by item (`j`/`k`, `ctrl-d`/`ctrl-u`, `gg`/`G`, `]e`/`[e`),
//! follows the newest line while it is on it, expands one line's whole payload
//! (`enter` or `f`, `escape` folds it), narrows them (`s`, `:filter`) and
//! searches them (`/`, `?`, `n`, `N`). An expanded payload scrolls in a box
//! of its own: while the cursor is on its line, the keys that move the
//! cursor scroll it instead (`j`/`k` a row, `ctrl-d`/`ctrl-u` half the box,
//! `gg`/`G` to its ends).
//!
//! As a pane it is out of the strip's `alt-h`/`alt-l` order: `q` goes back
//! to the thread's column, a verdict given here is the thread's and settles
//! only what the column showed, and the title row says `↑ new` while the
//! column has a message the user has not seen (`Frame::open_pane`).

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use dioxus_native::prelude::dioxus_html::geometry::PixelsVector2D;
use dioxus_native::prelude::*;
use rho_agent_hosts::hosts::HostStatus;
use rho_agent_types::{AgentId, UnixMs, WorksetId};
use rho_agents_client::log::{Filter, Line, LineId, Told};
use rho_agents_client::steering::pressing;
use rho_agents_client::work_name::log_title;
use rho_dealer::Addressed;
use rho_gui_frame::search::{ItemTexts, use_item_search};
use rho_gui_frame::{
    Answer, Behaviour, Command, Frame, Heading, Keyed, Mode, Prompt, ScreenProps, Spelling,
    use_frame, use_here, use_screen,
};

use crate::model::Model;
use crate::naming::Names;
use crate::screen::{Move, Scroller};

/// `log:<workset>`: the raw log of a workset, a pane on the strip of the
/// thread it was opened from
/// ([SPEC-agent-address](../../../rho-agents-client/specs/SPEC-agent-address.
/// md)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LogAddress {
    pub workset: WorksetId,
}

impl Addressed for LogAddress {
    const KIND: &'static str = "log";

    fn rest(&self) -> String {
        self.workset.to_string()
    }

    fn from_rest(rest: &str) -> Option<Self> {
        Some(Self {
            workset: rest.parse().ok()?,
        })
    }
}

pub static FILTER_LOG: Spelling = Spelling {
    name: "filter log",
    aliases: &[("filter", 9), ("narrow log", 7), ("only", 5)],
    argument: Some("prompt, tool, error, agent or words"),
};

/// Where the cursor is: on a line, or on the newest line whichever it is,
/// following the log as it grows (the live tail).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cursor {
    Tail,
    On(LineId),
}

impl Cursor {
    /// The cursor's line among `lines`: the newest on the tail, else its
    /// own, or the first after it when the filter hides it.
    pub(crate) fn index(self, lines: &[Arc<Line>]) -> Option<usize> {
        let last = lines.len().checked_sub(1)?;
        Some(match self {
            Self::Tail => last,
            Self::On(id) => lines.partition_point(|line| line.id < id).min(last),
        })
    }

    /// The cursor on line `at` of `lines`: the newest line is the tail.
    pub(crate) fn at(at: usize, lines: &[Arc<Line>]) -> Self {
        match lines.get(at) {
            Some(line) if at + 1 < lines.len() => Self::On(line.id),
            _ => Self::Tail,
        }
    }

    /// Where `step` takes it.
    pub(crate) fn moved(self, step: Move, lines: &[Arc<Line>]) -> Self {
        match self.index(lines).and_then(|at| step.apply(at, lines.len())) {
            Some(at) => Self::at(at, lines),
            None => self,
        }
    }
}

/// The next (or, `back`, previous) error line from `at`; `None` when there
/// is none that way, so the cursor stays where it is.
pub(crate) fn next_error(lines: &[Arc<Line>], at: usize, back: bool) -> Option<usize> {
    let is_error = |index: &usize| lines[*index].kind.is_error();
    match back {
        false => (at + 1..lines.len()).find(is_error),
        true => (0..at.min(lines.len())).rev().find(is_error),
    }
}

/// How many lines are in the page at most, around the cursor: a log of
/// thousands of lines draws these.
const WINDOW: usize = 240;

/// How far `ctrl-d` and `ctrl-u` move.
const PAGE: isize = 20;

/// The lines in the page: [`WINDOW`] of them, the cursor's in the middle
/// when it can be, the newest at the end on the tail.
pub(crate) fn window(len: usize, at: usize) -> Range<usize> {
    let start = at
        .saturating_sub(WINDOW / 2)
        .min(len.saturating_sub(WINDOW));
    start..(start + WINDOW).min(len)
}

/// One line as the page draws it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Drawn {
    pub key: String,
    pub words: Words,
    pub current: bool,
    /// Its kind is drawn as a failure's.
    pub error: bool,
    /// The whole payload, while the line is expanded.
    pub payload: Option<String>,
}

/// The lines of `window` as drawn: the cursor's marked, the expanded one
/// with its whole payload under it.
pub(crate) fn drawn(
    lines: &[Arc<Line>],
    window: Range<usize>,
    at: Option<usize>,
    expanded: Option<LineId>,
    words: &impl Fn(&Line) -> Words,
) -> Vec<Drawn> {
    lines[window.clone()]
        .iter()
        .zip(window)
        .map(|(line, index)| Drawn {
            key: key(line.id),
            words: words(line),
            current: Some(index) == at,
            error: line.kind.is_error(),
            payload: (expanded == Some(line.id)).then(|| line.payload().to_owned()),
        })
        .collect()
}

fn key(id: LineId) -> String {
    format!("log-{}-{}", id.at.0, id.part)
}

/// A line's words, `14:03:22 · eng-q9tz · tool    · exec run()`, in the
/// three parts the page draws: its kind alone is coloured. `agent` is
/// `None` when the workset has one agent, whose code would say nothing:
/// `14:03:22 · tool    · exec run()`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Words {
    /// The time, and the agent when there are several, up to the kind.
    pub head: String,
    /// The kind, padded so the summaries line up.
    pub kind: String,
    /// From the separator after the kind on.
    pub tail: String,
}

impl Words {
    fn of(line: &Line, agent: Option<&str>) -> Self {
        let head = match agent {
            Some(agent) => format!("{} · {agent} · ", stamp(line.time)),
            None => format!("{} · ", stamp(line.time)),
        };
        Self {
            head,
            kind: format!("{:<7}", line.kind.word()),
            tail: format!(" · {}", line.summary),
        }
    }

    /// The whole line, as search reads it.
    fn line(&self) -> String {
        format!("{}{}{}", self.head, self.kind, self.tail)
    }
}

/// When it happened, to the second: the time today, the day too before.
fn stamp(at: UnixMs) -> String {
    let Ok(at) = jiff::Timestamp::from_millisecond(at.0 as i64) else {
        return "--:--:--".to_owned();
    };
    let zone = crate::zone();
    let at = at.to_zoned(zone.clone());
    let today = jiff::Timestamp::now().to_zoned(zone).date();
    match at.date() == today {
        true => at.strftime("%H:%M:%S").to_string(),
        false => at.strftime("%b %-d %H:%M:%S").to_string(),
    }
}

/// The lines as a memo holds them: the same list while it is the same
/// `Rc`, so a page redraws only when the lines moved.
#[derive(Clone, Default)]
struct Lines(Rc<Vec<Arc<Line>>>);

impl PartialEq for Lines {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// What a screen's lines were merged from: the same again merges the same.
#[derive(PartialEq)]
struct Merged {
    agents: Vec<AgentId>,
    filter: Filter,
    told: Told,
}

/// What the screen reads of the workset: its agents, each with the names
/// a filter knows it by, and the title row.
#[derive(Clone, Debug, Default, PartialEq)]
struct Work {
    agents: Vec<AgentId>,
    names: Vec<(AgentId, Vec<String>)>,
    codes: Vec<(AgentId, String)>,
    title: String,
    runtime: Option<String>,
}

impl Work {
    /// What the log calls `agent`, such as `eng-q9tz`; `None` while the
    /// workset has only the one agent, so its lines need no name.
    fn code(&self, agent: AgentId) -> Option<String> {
        if self.agents.len() < 2 {
            return None;
        }
        Some(
            self.codes
                .iter()
                .find(|(known, _)| *known == agent)
                .map_or_else(|| agent.encoded(), |(_, code)| code.clone()),
        )
    }

    /// `line`'s words, its agent named when there are several.
    fn words(&self, line: &Line) -> Words {
        Words::of(line, self.code(line.agent).as_deref())
    }
}

fn work(names: &Names, workset: WorksetId) -> Work {
    let agents = names.map.workset_agents(workset);
    let Some(lead) = agents.first().copied() else {
        return Work {
            title: log_title("workset"),
            ..Work::default()
        };
    };
    let codes: Vec<_> = agents
        .iter()
        .map(|agent| (*agent, names.map.agent_code(*agent)))
        .collect();
    Work {
        names: codes
            .iter()
            .map(|(agent, code)| {
                let mut known = vec![code.clone()];
                known.extend(names.map.agent_display_name(*agent).map(str::to_owned));
                (*agent, known)
            })
            .collect(),
        codes,
        title: log_title(&names.work_name(lead).work()),
        runtime: names.map.agent_spec(lead).map(|spec| spec.runtime_label()),
        agents,
    }
}

/// What the title row and the empty page say beside the lines.
#[derive(Clone, Debug, PartialEq)]
struct State {
    /// What the work does, most pressing first: `working`, `failed`; and
    /// whether it stopped, which only `failed` and `lost` draw in red. A
    /// model being retried is `retrying` in the calm tone, as `stuck` is.
    activity: Option<(String, bool)>,
    /// `lab away`, while the host is not online.
    away: Option<String>,
    /// Why there are no lines.
    empty: Option<String>,
}

#[allow(non_snake_case)]
pub fn LogScreen(ScreenProps { address }: ScreenProps) -> Element {
    let frame = use_frame();
    let model = use_hook(|| {
        frame
            .published::<Model>()
            .expect("the agents model is published")
    });
    let Some(log) = use_hook(|| LogAddress::from_address(&address)) else {
        return rsx! { div { class: "gone", "nothing is at {address}" } };
    };
    let workset = log.workset;
    use_effect(move || model.show(workset));
    use_drop(move || model.hide(workset));
    let here = use_here();

    let work = use_memo(move || {
        let map = model.map.read();
        let mail = crate::mailbox(frame);
        let mail = mail.as_ref().map(|mail| mail.read());
        work(
            &Names {
                map: &map,
                mail: mail.as_deref(),
            },
            workset,
        )
    });
    let filter = use_signal(Filter::default);
    // The lines last merged, and what they were merged from.
    let mut last = use_hook(|| CopyValue::new((None::<Merged>, Lines::default())));
    let lines = use_memo(move || {
        // Out of view, it reads nothing, so nothing it would read wakes it.
        if !here.shown() {
            return last.peek().1.clone();
        }
        let agents = work.read().agents.clone();
        let filter = filter.read().clone();
        let held = model.agents.read();
        let from = Merged {
            told: held.logs.told_of(&agents),
            agents,
            filter,
        };
        // Rows for agents of another workset move nothing here.
        if last.peek().0.as_ref() == Some(&from) {
            return last.peek().1.clone();
        }
        let lines = Lines(Rc::new(held.logs.lines(&from.agents, &from.filter)));
        last.set((Some(from), lines.clone()));
        lines
    });
    let state = use_memo(move || {
        let work = work.read();
        let runtimes = model.runtimes.read();
        let activity = work
            .agents
            .iter()
            .filter_map(|agent| runtimes.get(*agent))
            .map(|heard| heard.state.activity())
            .min_by_key(|activity| pressing(*activity))
            .map(|activity| {
                (
                    activity.word().to_owned(),
                    matches!(
                        activity,
                        rho_agent_types::Activity::Failed | rho_agent_types::Activity::Lost
                    ),
                )
            });
        let map = model.map.read();
        let away = work
            .agents
            .first()
            .and_then(|lead| map.host_of_agent(*lead))
            .and_then(|host| frame.hosts().into_iter().find(|view| view.id == host))
            .filter(|view| view.status != HostStatus::Online)
            .map(|view| format!("{} away", view.name));
        let empty = if work.agents.is_empty() {
            Some(match map.unlisted_hosts().is_empty() {
                true => "workset not found".to_owned(),
                false => "loading log…".to_owned(),
            })
        } else if !lines.read().0.is_empty() {
            None
        } else if let Some(away) = &away {
            Some(away.clone())
        } else if model.agents.read().logs.loading(&work.agents) {
            Some("loading log…".to_owned())
        } else if filter.read().is_empty() {
            Some("no events yet".to_owned())
        } else {
            Some("no event matches the filter".to_owned())
        };
        State {
            activity,
            away,
            empty,
        }
    });

    let cursor = use_signal(|| Cursor::Tail);
    let expanded = use_signal(|| None::<LineId>);
    let scroller = Scroller::use_new();
    // The keys that wait for a second: `g` of `gg`, `]` or `[` of `]e`.
    let pending = use_hook(|| CopyValue::new(None::<char>));
    let item_search = use_item_search();

    // The cursor is kept in view as it moves or its line opens; on the
    // tail, the newest line is. A line arriving elsewhere leaves the page
    // where the reader scrolled it.
    let mut revealed = use_hook(|| CopyValue::new(None::<(LineId, Option<LineId>)>));
    use_effect(move || {
        let lines = lines.read();
        let at = cursor.read().index(&lines.0);
        let open = *expanded.read();
        match (*cursor.peek(), at) {
            (Cursor::Tail, _) => {
                revealed.set(None);
                scroller.to_end();
            }
            (Cursor::On(_), Some(at)) => {
                let shown = (lines.0[at].id, open);
                if *revealed.peek() != Some(shown) {
                    revealed.set(Some(shown));
                    scroller.reveal(&key(shown.0));
                }
            }
            _ => {}
        }
    });
    let payload = Payload::use_new();

    let go = move |to: Cursor| set(cursor, to);
    // What `/`, `?`, `n` and `N` find among: each line's words.
    let texts: ItemTexts = Rc::new(move || {
        let work = work.peek();
        lines
            .peek()
            .0
            .iter()
            .map(|line| work.words(line).line())
            .collect()
    });
    let ask_filter = move || ask_filter(frame, work, filter);

    use_screen(move || {
        Behaviour::new()
            .commands(move || {
                vec![
                    Command::new(&FILTER_LOG, move |frame, _, typed| match typed {
                        Some(typed) => {
                            let names = work.peek().names.clone();
                            set(filter, Filter::parse(&typed, &names));
                            let _ = frame;
                        }
                        None => ask_filter(),
                    })
                    .keys("s"),
                ]
            })
            .keys(move |key, mode| {
                let mut pending = pending;
                if mode != Mode::Normal {
                    return Keyed::Passed;
                }
                let modifiers = key.modifiers();
                if modifiers.alt() || modifiers.meta() {
                    return Keyed::Passed;
                }
                let lines_memo = lines;
                let lines = lines.peek().clone();
                let lines = &lines.0;
                let typed = match key.key() {
                    Key::Character(c) if !modifiers.ctrl() => Some(c),
                    _ => None,
                };
                // The second key of `gg`, `]e` or `[e`.
                // In the cursor's line's payload, the cursor's moves scroll it.
                let in_payload = cursor.peek().index(lines).map(|at| lines[at].id)
                    == *expanded.peek()
                    && expanded.peek().is_some();
                if let Some(first) = pending.take() {
                    let now = *cursor.peek();
                    match (first, typed.as_deref()) {
                        ('g', Some("g")) if in_payload => payload.scroll(Move::First),
                        ('g', Some("g")) => go(now.moved(Move::First, lines)),
                        (']' | '[', Some("e")) => {
                            let at = now.index(lines).unwrap_or(0);
                            match next_error(lines, at, first == '[') {
                                Some(error) => go(Cursor::at(error, lines)),
                                None => frame.echo("no error that way"),
                            }
                        }
                        _ => {}
                    }
                    return Keyed::Handled;
                }
                match typed.as_deref() {
                    Some(first @ ("g" | "]" | "[")) => {
                        pending.set(first.chars().next());
                        return Keyed::Handled;
                    }
                    Some("G") => {
                        match in_payload {
                            true => payload.scroll(Move::Last),
                            false => go(Cursor::Tail),
                        }
                        return Keyed::Handled;
                    }
                    Some("s") => {
                        ask_filter();
                        return Keyed::Handled;
                    }
                    Some("/" | "?" | "n" | "N") => {
                        let at = cursor.peek().index(lines).unwrap_or(0);
                        let to: Rc<dyn Fn(usize)> = Rc::new(move |found| {
                            go(Cursor::at(found, &lines_memo.peek().0));
                        });
                        return item_search.key(frame, key, texts.clone(), at, to);
                    }
                    Some("f") => {
                        expand(lines, *cursor.peek(), expanded);
                        return Keyed::Handled;
                    }
                    _ => {}
                }
                match key.key() {
                    Key::Named(NamedKey::Enter) => {
                        expand(lines, *cursor.peek(), expanded);
                        return Keyed::Handled;
                    }
                    Key::Named(NamedKey::Escape) if expanded.peek().is_some() => {
                        set(expanded, None);
                        return Keyed::Handled;
                    }
                    _ => {}
                }
                if in_payload && let Some(step) = Move::of(key, PAGE) {
                    payload.scroll(step);
                    return Keyed::Handled;
                }
                // The cursor is read before `go` writes it: a read still
                // held while it writes would panic.
                let to = match Move::of(key, PAGE) {
                    Some(Move::Last) => Cursor::Tail,
                    Some(step) => cursor.peek().moved(step, lines),
                    None => return Keyed::Passed,
                };
                go(to);
                Keyed::Handled
            })
    });

    let state = state.read().clone();
    let work_now = work.read().clone();
    let lines_now = lines.read().clone();
    let at = cursor.read().index(&lines_now.0);
    let page = window(lines_now.0.len(), at.unwrap_or(0));
    let shown = drawn(&lines_now.0, page, at, *expanded.read(), &|line| {
        work_now.words(line)
    });
    let filtered = filter.read().typed.clone();
    rsx! {
        div { class: "agents-page agents-log",
            Heading { title: work_now.title.clone(),
                if let Some(runtime) = &work_now.runtime {
                    span { class: "context", "{runtime}" }
                }
                if let Some((words, failed)) = &state.activity {
                    span { class: if *failed { "marker failed" } else { "marker" }, "{words}" }
                }
                if let Some(away) = &state.away {
                    span { class: "marker failed", "{away}" }
                }
            }
            div { class: "agents-scroll",
                onmounted: move |event| scroller.mounted(event.data()),
                div {
                    class: "log-lines",
                    // Laid out taller, as the log first fills or grows, the
                    // tail is kept in view: only now is its end known.
                    onresize: move |_| {
                        if *cursor.peek() == Cursor::Tail {
                            scroller.to_end();
                        }
                    },
                    if !filtered.is_empty() {
                        div { class: "log-filter", "filter: {filtered}" }
                    }
                    if let Some(empty) = &state.empty {
                        div { class: "agents-quiet", "{empty}" }
                    }
                    for line in shown {
                        div {
                            key: "{line.key}",
                            class: if line.current { "log-line current" } else { "log-line" },
                            onmounted: {
                                let key = line.key.clone();
                                move |event: MountedEvent| scroller.item(key.clone(), event.data())
                            },
                            div {
                                class: "text",
                                // Every line's words are one row: any measures
                                // a payload's.
                                onmounted: move |event: MountedEvent| payload.row(event.data()),
                                "{line.words.head}"
                                span {
                                    class: if line.error { "kind error" } else { "kind" },
                                    "{line.words.kind}"
                                }
                                "{line.words.tail}"
                            }
                            if let Some(words) = &line.payload {
                                div {
                                    class: "log-payload",
                                    onmounted: move |event: MountedEvent| payload.mounted(event.data()),
                                    "{words}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The expanded payload's box, which the keys scroll, and a line's words,
/// one row tall, which measure one step of it.
#[derive(Clone, Copy)]
struct Payload {
    view: CopyValue<Option<Rc<MountedData>>>,
    row: CopyValue<Option<Rc<MountedData>>>,
}

impl Payload {
    fn use_new() -> Self {
        use_hook(|| Self {
            view: CopyValue::new(None),
            row: CopyValue::new(None),
        })
    }

    fn mounted(self, view: Rc<MountedData>) {
        let mut slot = self.view;
        slot.set(Some(view));
    }

    fn row(self, row: Rc<MountedData>) {
        let mut slot = self.row;
        slot.set(Some(row));
    }

    /// Scrolls the box as `step` would move the cursor: a row for one,
    /// half the box for a page, or to an end.
    fn scroll(self, step: Move) {
        let (Some(view), Some(row)) = (self.view.peek().clone(), self.row.peek().clone()) else {
            return;
        };
        spawn(async move {
            let (Ok(frame), Ok(offset), Ok(size), Ok(row)) = (
                view.get_client_rect().await,
                view.get_scroll_offset().await,
                view.get_scroll_size().await,
                row.get_client_rect().await,
            ) else {
                return;
            };
            let bottom = (size.height - frame.height()).max(0.0);
            let y = payload_scroll(step, offset.y, row.height(), frame.height(), bottom);
            let _ = view
                .scroll(PixelsVector2D::new(offset.x, y), ScrollBehavior::Instant)
                .await;
        });
    }
}

/// Where `step` scrolls a payload box `height` tall, now at `at` and at
/// most `bottom`, whose rows are `row` tall: a row for a step of one, half
/// the box in whole rows for a page.
fn payload_scroll(step: Move, at: f64, row: f64, height: f64, bottom: f64) -> f64 {
    let y = match step {
        Move::First => 0.0,
        Move::Last => bottom,
        Move::By(1) => at + row,
        Move::By(-1) => at - row,
        Move::By(page) => {
            let half = ((height / 2.0) / row).floor().max(1.0) * row;
            at + half * page.signum() as f64
        }
    };
    y.clamp(0.0, bottom)
}

fn set<T: 'static>(mut signal: Signal<T>, value: T) {
    signal.set(value);
}

/// `enter` or `f`: the cursor's line opens to its whole payload, or folds
/// again.
fn expand(lines: &[Arc<Line>], cursor: Cursor, expanded: Signal<Option<LineId>>) {
    let Some(line) = cursor.index(lines).map(|at| &lines[at]) else {
        return;
    };
    let open = *expanded.peek() != Some(line.id);
    set(expanded, open.then_some(line.id));
}

/// `s` or `filter log`: asks what to narrow the log to, the line as it
/// stands to start from, and narrows it as it is typed. Cancelling puts
/// back what it was.
fn ask_filter(frame: Frame, work: Memo<Work>, filter: Signal<Filter>) {
    let before = filter.peek().clone();
    let names = work.peek().names.clone();
    let offered: Vec<Answer> = ["prompt", "tool", "error"]
        .into_iter()
        .map(|kind| Answer {
            text: kind.to_owned(),
            word: "kind".to_owned(),
            ..Default::default()
        })
        .chain(names.iter().flat_map(|(_, known)| {
            known.iter().map(|name| Answer {
                text: name.clone(),
                word: "agent".to_owned(),
                ..Default::default()
            })
        }))
        .collect();
    let typed_names = names.clone();
    frame.ask(
        Prompt::new(
            "filter:",
            move |line| {
                let word = line.rsplit(' ').next().unwrap_or_default().to_lowercase();
                offered
                    .iter()
                    .filter(|answer| answer.text.to_lowercase().starts_with(&word))
                    .cloned()
                    .collect()
            },
            move |_, line, _| set(filter, Filter::parse(&line, &names)),
        )
        .completes_last_word()
        .line(before.typed.clone())
        .on_typed(move |_, line| set(filter, Filter::parse(line, &typed_names)))
        .on_cancel(move |_| set(filter, before.clone())),
    );
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{AgentIdDomain, Wpos};
    use rho_agents_client::log::{Call, Kind};
    use rho_dealer::Address;

    use super::*;

    fn line(at: u64, kind: Kind, summary: &str, payload: &str) -> Arc<Line> {
        Arc::new(Line::new(
            LineId {
                at: Wpos(at),
                part: 0,
            },
            AgentId::from_counter(1, &AgentIdDomain(7)).unwrap(),
            UnixMs(0),
            kind,
            summary.into(),
            payload.into(),
        ))
    }

    fn log(kinds: &[Kind]) -> Vec<Arc<Line>> {
        kinds
            .iter()
            .enumerate()
            .map(|(at, kind)| line(at as u64 * 2, *kind, &format!("line {at}"), "payload"))
            .collect()
    }

    /// The tail follows new lines only while the cursor is on the newest:
    /// a step up leaves it, a new line keeps the cursor where it was, and
    /// `G` takes it back to the tail, which follows again.
    #[test]
    fn the_live_tail_holds_only_at_the_end_and_g_attaches_it() {
        let mut lines = log(&[Kind::Reply; 3]);
        let mut cursor = Cursor::Tail;
        assert_eq!(cursor.index(&lines), Some(2));
        cursor = cursor.moved(Move::By(-1), &lines);
        assert_eq!(cursor, Cursor::On(lines[1].id));
        lines.push(line(9, Kind::Reply, "new", "new"));
        assert_eq!(cursor.index(&lines), Some(1), "off the tail, it stays");
        // Stepping down onto the newest attaches it again.
        cursor = cursor.moved(Move::By(1), &lines).moved(Move::By(1), &lines);
        assert_eq!(cursor, Cursor::Tail);
        lines.push(line(11, Kind::Reply, "newer", "newer"));
        assert_eq!(cursor.index(&lines), Some(4), "on the tail, it follows");
        cursor = cursor.moved(Move::First, &lines);
        assert_eq!(cursor.index(&lines), Some(0));
        // `G` is the tail, wherever the cursor was.
        cursor = Cursor::Tail;
        lines.push(line(13, Kind::Reply, "newest", "newest"));
        assert_eq!(cursor.index(&lines), Some(5));
        assert_eq!(Cursor::at(5, &lines), Cursor::Tail);
        assert_eq!(Cursor::at(4, &lines), Cursor::On(lines[4].id));
    }

    /// A cursor whose line a filter hides lands on the first line after it.
    #[test]
    fn a_hidden_line_leaves_the_cursor_on_the_next() {
        let lines = log(&[Kind::Reply; 4]);
        let cursor = Cursor::On(lines[1].id);
        let filtered = vec![lines[0].clone(), lines[2].clone(), lines[3].clone()];
        assert_eq!(cursor.index(&filtered), Some(1));
        let at_end = Cursor::On(lines[3].id);
        assert_eq!(at_end.index(&lines[..2]), Some(1), "past the end, the last");
    }

    /// `]e` goes to the next error, a failed call too, and with none after
    /// the cursor it stays put; `[e` goes back.
    #[test]
    fn next_error_stays_put_when_there_is_none_further() {
        let lines = log(&[
            Kind::Reply,
            Kind::Error,
            Kind::Tool(Call::Done),
            Kind::Tool(Call::Failed),
            Kind::Reply,
        ]);
        assert_eq!(next_error(&lines, 0, false), Some(1));
        assert_eq!(next_error(&lines, 1, false), Some(3));
        assert_eq!(next_error(&lines, 3, false), None);
        assert_eq!(next_error(&lines, 4, false), None);
        assert_eq!(next_error(&lines, 4, true), Some(3));
        assert_eq!(next_error(&lines, 1, true), None);
    }

    /// An expanded line draws its whole payload, not its summary; the
    /// others draw their line alone.
    #[test]
    fn an_expanded_line_shows_its_whole_payload() {
        let payload =
            "Task\ndescription: review\nprompt: Review the clock test.\nLook at retry.rs line 40.";
        let lines = vec![
            line(0, Kind::Prompt, "user: go", "user: go"),
            line(2, Kind::Tool(Call::Done), "Task review", payload),
        ];
        let words = |line: &Line| Words::of(line, None);
        let page = drawn(&lines, 0..2, Some(1), Some(lines[1].id), &words);
        assert_eq!(page[1].payload.as_deref(), Some(payload));
        assert_eq!(page[1].words.tail, " · Task review");
        assert!(page[1].current);
        assert_eq!(page[0].payload, None);
        assert!(
            drawn(&lines, 0..2, Some(1), None, &words)
                .iter()
                .all(|line| line.payload.is_none())
        );
    }

    /// A workset of one agent leaves its code off every line; with a
    /// second agent each line names its own. Only the kind is set apart,
    /// padded so the summaries line up.
    #[test]
    fn a_line_names_its_agent_only_among_several() {
        let domain = AgentIdDomain(7);
        let (first, second) = (
            AgentId::from_counter(1, &domain).unwrap(),
            AgentId::from_counter(2, &domain).unwrap(),
        );
        let error = line(0, Kind::Error, "refused", "refused");
        let alone = Work {
            agents: vec![first],
            codes: vec![(first, "eng-aaaa".into())],
            ..Work::default()
        };
        let words = alone.words(&error);
        assert!(!words.line().contains("eng-aaaa"), "{words:?}");
        assert_eq!(words.head.matches('·').count(), 1, "{words:?}");
        assert_eq!(words.kind, "error  ");
        assert_eq!(words.tail, " · refused");
        let together = Work {
            agents: vec![first, second],
            codes: vec![(first, "eng-aaaa".into()), (second, "eng-bbbb".into())],
            ..Work::default()
        };
        let words = together.words(&error);
        assert!(words.head.ends_with(" · eng-aaaa · "), "{words:?}");
        assert_eq!(words.kind, "error  ");
        assert!(words.line().ends_with("eng-aaaa · error   · refused"));
    }

    /// In an expanded payload `j`/`k` scroll a row, `ctrl-d`/`ctrl-u` half
    /// the box in whole rows, and `gg`/`G` to its ends, never past them.
    #[test]
    fn the_keys_scroll_an_expanded_payload_within_its_box() {
        // Rows of 24 px in a box 300 px tall, 1000 px of it out of view.
        let scroll = |step, at| payload_scroll(step, at, 24.0, 300.0, 1000.0);
        assert_eq!(scroll(Move::By(1), 0.0), 24.0);
        assert_eq!(scroll(Move::By(-1), 0.0), 0.0, "not above the top");
        assert_eq!(scroll(Move::By(PAGE), 48.0), 48.0 + 144.0, "six whole rows");
        assert_eq!(scroll(Move::By(-PAGE), 100.0), 0.0);
        assert_eq!(scroll(Move::By(PAGE), 990.0), 1000.0, "not past the end");
        assert_eq!(scroll(Move::Last, 10.0), 1000.0);
        assert_eq!(scroll(Move::First, 500.0), 0.0);
    }

    /// The page holds the cursor's line, and the newest on the tail.
    #[test]
    fn the_page_holds_the_cursor() {
        assert_eq!(window(10, 3), 0..10);
        assert_eq!(window(1000, 999), 760..1000);
        assert_eq!(window(1000, 500), 380..620);
        assert_eq!(window(0, 0), 0..0);
    }

    /// A log's address names its workset alone: the thread it is a pane
    /// of is the place it is opened on.
    #[test]
    fn a_log_address_reads_back() {
        let log = LogAddress {
            workset: "0123456789ab".parse().unwrap(),
        };
        let address = log.address();
        assert_eq!(address.key(), "log:0123456789ab");
        assert_eq!(LogAddress::from_address(&address), Some(log));
        for bad in ["log:", "log:0123456789ab/yyyy/41", "log:xyz"] {
            let read = Address::parse(bad).and_then(|address| LogAddress::from_address(&address));
            assert_eq!(read, None, "{bad}");
        }
    }
}
