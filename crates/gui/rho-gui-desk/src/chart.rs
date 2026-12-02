//! The usage chart (`usage.Chart`): how much allowance each account has
//! left and what the agents have spent, over the last week or month. The
//! words come first, each account's allowance on its own row; the picture
//! is under them, with its values at the left and the days below.
//!
//! The chart asks every attached host for what it draws when it opens
//! and when it switches to another picture or window, and asks a host
//! again when it comes back; each answer lands as it comes
//! (`rho_agents_client::charts`). A host that answers with an error is a
//! quiet row of its own, `lab · no answer: …`, until it answers
//! (`usage.rule a host that cannot answer is named`).
//!
//! On the rate limit chart, `enter` on an account's row, or typing the
//! label `f` puts on it, switches Claude to it: on the host the row names
//! with several hosts attached, else on every host whose agents wait on
//! an empty allowance. The account each host's Claude agents run on is
//! starred, as its GPT one is.
//! While an empty allowance is a card, the chart is about it
//! ([`CardHere::Notice`]): a pull passes over it and `space s` snoozes it.

use std::collections::HashMap;
use std::hash::{Hash as _, Hasher as _};
use std::rc::Rc;

use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::*;
use peniko::Color;
use peniko::color::{Oklch, OpaqueColor};
use rho_agent_hosts::HostId;
use rho_agent_hosts::hosts::HostStatus;
use rho_agents_client::charts::{self, Chart, Request, Summary, Usage, UsageChart};
use rho_agents_client::now_ms;
use rho_agents_client::protocol::{
    AgentCostDistribution, ClaudeAccounts, GlobalUsage, QuotaHistory,
};
use rho_agents_client::quota::{HostNames, Quotas};
use rho_agents_client::remote::AgentsLink;
use rho_agents_client::usage::{DayMark, MODEL_BANDS, SeriesColor, dollars};
use rho_dealer::Addressed as _;
use rho_gui_content::{PagePick, use_picker};
use rho_gui_frame::search::{ItemTexts, use_item_search};
use rho_gui_frame::{
    Behaviour, CardHere, Keyed, Mode, SWITCH_CLAUDE_ACCOUNT, ScreenProps, use_here, use_screen,
};

use crate::plot::{Mark, Picture};
use crate::system::Desk;

/// How many points a series is reduced to: about one per pixel across the
/// picture.
const COLUMNS: usize = 960;
/// About how wide the picture is on a laptop, in pixels, for keeping the
/// day names under it apart.
const WIDTH: f32 = 960.0;

/// What the hosts answered for the spend charts, kept per host. Their
/// allowances are the window's one [`Quotas`], which the agents system
/// publishes with each host's account and the chart fills with history.
#[derive(Default)]
pub(crate) struct Answers {
    usage: Usage,
    /// Each host that answered a chart with an error, and the error, until
    /// it answers that chart.
    failed: HashMap<(HostId, UsageChart), String>,
}

impl Answers {
    /// Notes how `host` answered `chart`.
    fn answered(&mut self, host: HostId, chart: UsageChart, error: Option<String>) {
        match error {
            Some(error) => self.failed.insert((host, chart), error),
            None => self.failed.remove(&(host, chart)),
        };
    }
}

/// The window's allowances, as the agents system publishes them.
fn quotas(desk: Desk) -> Signal<Quotas> {
    desk.frame
        .published::<Signal<Quotas>>()
        .expect("the agents system publishes the quotas when it is made")
}

/// The attached hosts by the names the user gave them.
struct Named(Vec<(HostId, String)>);

impl HostNames for Named {
    fn names(&self) -> Vec<(HostId, String)> {
        self.0.clone()
    }
}

/// The attached hosts whose answers `chart` shows: an away one among
/// them is red in the status bar while it is in view, as what it shows of
/// that host may be old. An away host it holds nothing from is not read,
/// and is said calmly.
pub(crate) fn reads(desk: Desk, chart: UsageChart) -> Vec<HostId> {
    let (answers, quotas) = (desk.answers.read(), quotas(desk));
    let quotas = quotas.read();
    desk.frame
        .hosts()
        .into_iter()
        .map(|host| host.id)
        .filter(|host| match chart.chart {
            Chart::RateLimit => quotas.has_history_of(*host),
            _ => answers.usage.answered(chart, *host),
        })
        .collect()
}

/// Asks every host in `hosts` for what `chart` draws.
fn ask(desk: Desk, chart: UsageChart, hosts: &[(HostId, String)]) {
    for (host, _) in hosts.iter().cloned() {
        let Some(link) = desk.frame.link(host) else {
            continue;
        };
        let link = AgentsLink::new(link);
        let runtime = desk.frame.runtime();
        let mut answers = desk.answers;
        match chart.request(now_ms()) {
            Request::QuotaHistory => {
                let reply = runtime.spawn(link.call(QuotaHistory));
                // The account its Claude agents run on is the one starred.
                let accounts = runtime.spawn(link.call(ClaudeAccounts));
                let mut quotas = quotas(desk);
                spawn(async move {
                    if let Ok(Ok(list)) = accounts.await {
                        quotas.write().set_claude_account(host, list.current);
                    }
                });
                spawn(async move {
                    match reply.await {
                        Ok(Ok(series)) => {
                            quotas.write().set_history(host, series);
                            answers.write().answered(host, chart, None);
                        }
                        Ok(Err(error)) => {
                            answers
                                .write()
                                .answered(host, chart, Some(format!("{error:#}")));
                        }
                        Err(_) => {}
                    }
                });
            }
            Request::GlobalUsage { since_ms } => {
                let reply = runtime.spawn(link.call(GlobalUsage { since_ms }));
                spawn(async move {
                    match reply.await {
                        Ok(Ok(series)) => {
                            let mut answers = answers.write();
                            answers.usage.record_spend(chart, host, series);
                            answers.answered(host, chart, None);
                        }
                        Ok(Err(error)) => {
                            answers
                                .write()
                                .answered(host, chart, Some(format!("{error:#}")));
                        }
                        Err(_) => {}
                    }
                });
            }
            Request::AgentCostDistribution { since_ms } => {
                let reply = runtime.spawn(link.call(AgentCostDistribution { since_ms }));
                spawn(async move {
                    match reply.await {
                        Ok(Ok(series)) => {
                            let mut answers = answers.write();
                            answers.usage.record_agent_cost(chart.days, host, series);
                            answers.answered(host, chart, None);
                        }
                        Ok(Err(error)) => {
                            answers
                                .write()
                                .answered(host, chart, Some(format!("{error:#}")));
                        }
                        Err(_) => {}
                    }
                });
            }
        }
    }
}

#[component]
pub(crate) fn ChartScreen(props: ScreenProps) -> Element {
    let desk = use_context::<Desk>();
    let first = UsageChart::from_address(&props.address).unwrap_or(UsageChart::FIRST);
    // Switching picture or window happens in place: one chart screen.
    let chart = use_signal(|| first);
    let pending = use_signal(|| None::<char>);
    // The height left under the words, and a row's, as laid out.
    let mut room = use_signal(|| 0.0_f64);
    let mut row = use_signal(|| 0.0_f64);
    // The words, a line each, and what they summarise, as of what the
    // hosts answered.
    let shown = use_memo(move || shown(desk, chart()));
    // The row the point is on, by what it reports, in the picture and
    // window it was put on: a live update keeps it on its row, another
    // picture or window puts it back on the first row. The words above
    // the rows are never under it.
    let picked = use_signal(|| None::<(UsageChart, Row)>);
    let at = move || {
        let picked = picked().filter(|(on, _)| *on == chart());
        line_of(&shown.read().lines, picked.map(|(_, row)| row).as_ref())
    };
    let go = move |to: usize| {
        let row = shown.peek().lines.get(to).map(|line| line.row.clone());
        if let Some(row) = row.filter(Row::takes_point) {
            let mut picked = picked;
            picked.set(Some((*chart.peek(), row)));
        }
    };
    let step = move |down: bool| {
        if let Some(to) = moved(&shown.peek().lines, at(), down) {
            go(to);
        }
    };
    // `/`, `?`, `n` and `N` find a line by its words, the point going to it.
    let search = use_item_search();
    let lines: ItemTexts = Rc::new(move || {
        let shown = shown.peek();
        shown.lines.iter().map(|line| line.text.clone()).collect()
    });
    let go: Rc<dyn Fn(usize)> = Rc::new(go);
    // `enter` on an account's row: Claude runs on it from now, on the
    // host the row names, or with one host attached on every host whose
    // agents wait on an empty allowance.
    let switch_to = move |account: String| {
        desk.frame
            .run_named(SWITCH_CLAUDE_ACCOUNT.name, Some(account));
    };
    let switch = move || {
        let account = at()
            .and_then(|at| shown.peek().lines.get(at).cloned())
            .and_then(|line| line.account);
        match account {
            Some(account) => {
                switch_to(account);
                Keyed::Handled
            }
            None => Keyed::Passed,
        }
    };
    // `f` labels each account's row, and typing a label switches to it.
    let picker = use_picker();
    let mut sheet = use_signal(|| None::<Rc<MountedData>>);
    let picked_row = use_callback(move |pick: PagePick| {
        if let PagePick::Marked(account) = pick {
            switch_to(account);
        }
    });
    let pick = move || {
        let accounts = shown.peek().lines.iter().any(|line| line.account.is_some());
        match (accounts, sheet.peek().clone()) {
            (true, Some(view)) => {
                picker.start(view, picked_row);
                Keyed::Handled
            }
            _ => Keyed::Passed,
        }
    };
    use_screen(move || {
        let (lines, go) = (lines.clone(), go.clone());
        Behaviour::new()
            .keys(move |key, mode| {
                let (mut chart, mut pending) = (chart, pending);
                if mode != Mode::Normal {
                    return Keyed::Passed;
                }
                if picker.key(key) {
                    return Keyed::Handled;
                }
                let c = match key.key() {
                    Key::Named(NamedKey::ArrowDown) => "j".to_owned(),
                    Key::Named(NamedKey::ArrowUp) => "k".to_owned(),
                    Key::Named(NamedKey::Enter) if pending.peek().is_none() => return switch(),
                    Key::Character(c) => c,
                    _ => {
                        pending.set(None);
                        return Keyed::Passed;
                    }
                };
                let held = *pending.peek();
                if held.is_none() {
                    let from = at().unwrap_or_default();
                    let keyed = search.key(desk.frame, key, lines.clone(), from, go.clone());
                    if keyed == Keyed::Handled {
                        return keyed;
                    }
                }
                match (held, c.as_str()) {
                    (None, "j" | "k") => {
                        step(c == "j");
                        Keyed::Handled
                    }
                    (None, "f") => pick(),
                    (None, "]" | "[") => {
                        pending.set(c.chars().next());
                        Keyed::Handled
                    }
                    (Some(_), "w") => {
                        pending.set(None);
                        let other = chart.peek().other_window();
                        chart.set(other);
                        Keyed::Handled
                    }
                    (Some(side), "v") => {
                        pending.set(None);
                        let next = chart.peek().step(side == ']');
                        chart.set(next);
                        Keyed::Handled
                    }
                    _ => {
                        pending.set(None);
                        Keyed::Passed
                    }
                }
            })
            .card(move || match desk.allowance_here() {
                Some(_) => CardHere::Notice,
                None => CardHere::None,
            })
            .point(move || desk.allowance_here())
    });
    // The hosts that answer now: a host coming back is asked again, since
    // what was asked while it was away failed.
    let online = use_memo(move || {
        desk.frame
            .hosts()
            .into_iter()
            .filter(|host| host.status == HostStatus::Online)
            .map(|host| host.id)
            .collect::<Vec<_>>()
    });
    // Whether the chart is the screen in view: kept behind another, it
    // asks nothing.
    let here = use_here();
    let in_view = use_memo(move || here.shown());
    let asked = use_hook(|| Rc::new(std::cell::RefCell::new(Asked::default())));
    use_effect(move || {
        let (chart, online, in_view) = (chart(), online(), in_view());
        let hosts: Vec<(HostId, String)> = desk
            .frame
            .hosts()
            .into_iter()
            .map(|host| (host.id, host.name))
            .collect();
        let attached: Vec<HostId> = hosts.iter().map(|(id, _)| *id).collect();
        let asks = asked.borrow_mut().asks(chart, online, in_view, &attached);
        let hosts: Vec<_> = hosts
            .into_iter()
            .filter(|(id, _)| asks.contains(id))
            .collect();
        ask(desk, chart, &hosts);
    });
    let chart = chart();
    let at = at();
    let shown = shown.read();
    // The picture takes whole rows of what the words leave, as rho-gui's
    // did: it was a block in an editor, which gives a block whole lines.
    let height = match (room(), row()) {
        (room, row) if room > 0.0 && row > 0.0 => Some((room / row).floor() * row),
        _ => None,
    };
    let picture = match &*shown.summary {
        Ok(summary) if summary.has_picture() => Some(picture(summary, height)),
        _ => None,
    };
    rsx! {
        style { {CSS} }
        // The look of the labels `f` puts on the account rows.
        style { {rho_gui_content::CSS} }
        div { class: "chart",
            div { class: "heading",
                span { class: "title", "usage" }
                span { class: "context", "  {chart.chart.title()}  {chart.days.count()}d" }
            }
            div {
                class: "sheet",
                onmounted: move |event: MountedEvent| sheet.set(Some(event.data())),
                for (index, line) in shown.lines.iter().enumerate().filter(|(_, line)| line.entry.is_none()) {
                    Line {
                        key: "{index}",
                        text: line.text.clone(),
                        quiet: line.quiet,
                        picked: Some(index) == at,
                    }
                }
                // The legend's stars, names and values each in a column of
                // their own, so the values line up.
                div { class: "legend",
                    for (index, line, entry) in shown
                        .lines
                        .iter()
                        .enumerate()
                        .filter_map(|(index, line)| Some((index, line, line.entry.clone()?)))
                    {
                        LegendRow {
                            key: "{index}",
                            entry,
                            color: line.color.clone(),
                            picked: Some(index) == at,
                            account: line.account.clone(),
                        }
                    }
                }
                div {
                    class: "room",
                    onresize: move |event: Event<ResizeData>| {
                        if let Ok(size) = event.get_content_box_size() {
                            room.set(size.height);
                        }
                    },
                    div {
                        class: "row",
                        onresize: move |event: Event<ResizeData>| {
                            if let Ok(size) = event.get_content_box_size() {
                                row.set(size.height);
                            }
                        },
                    }
                    if let Some(picture) = picture {
                        {picture}
                    }
                }
                for label in picker.page_labels() {
                    span {
                        class: "rho-island-label",
                        style: "left: {label.rect.x}px; top: {label.rect.y}px;",
                        b { "{label.typed}" }
                        "{label.rest}"
                    }
                }
            }
        }
    }
}

/// What a chart asked the hosts last. A new picture or window, or the
/// chart coming back into view, asks every attached host, so what it shows
/// is fresh and one that is away says so; otherwise only a host that has
/// come back is asked, since what was asked while it was away failed.
/// Kept behind another screen, it asks nothing.
#[derive(Default)]
struct Asked {
    /// The picture and window asked for, and the hosts that answered then,
    /// since the chart last came into view.
    last: Option<(UsageChart, Vec<HostId>)>,
}

impl Asked {
    /// Which of the `attached` hosts to ask now, with `online` answering
    /// and the chart `in_view` or not.
    fn asks(
        &mut self,
        chart: UsageChart,
        online: Vec<HostId>,
        in_view: bool,
        attached: &[HostId],
    ) -> Vec<HostId> {
        if !in_view {
            self.last = None;
            return Vec::new();
        }
        let before = self.last.replace((chart, online.clone()));
        attached
            .iter()
            .copied()
            .filter(|host| match &before {
                Some((was, answered)) if *was == chart => {
                    online.contains(host) && !answered.contains(host)
                }
                _ => true,
            })
            .collect()
    }
}

/// The line the point is on among `lines`: the one reporting `picked`
/// while it is there, else the first row that takes the point; none
/// when no row does.
fn line_of(lines: &[Words], picked: Option<&Row>) -> Option<usize> {
    picked
        .and_then(|row| lines.iter().position(|line| line.row == *row))
        .or_else(|| lines.iter().position(|line| line.row.takes_point()))
}

/// The row `down` (`j`) or up (`k`) from `at` among `lines` that takes the
/// point, staying on the first or the last of them: never on the words
/// above them.
fn moved(lines: &[Words], at: Option<usize>, down: bool) -> Option<usize> {
    let rows = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.row.takes_point())
        .map(|(index, _)| index);
    let at = at?;
    match down {
        true => rows.clone().find(|&row| row > at),
        false => rows.clone().filter(|&row| row < at).last(),
    }
    .or(Some(at))
}

/// What a line of the chart reports, which the point stays on while its
/// words change.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Row {
    /// The answer, by its place among the words above the rows.
    Header(usize),
    /// A host that did not answer, by what it said.
    NoAnswer(String),
    /// A legend entry, by the series it names: no two in a picture share
    /// a colour.
    Legend(SeriesColor),
}

impl Row {
    /// Whether the point steps onto it: every row but the words above
    /// them.
    fn takes_point(&self) -> bool {
        !matches!(self, Self::Header(_))
    }
}

/// The chart's words, a line each, and the summary they are read from.
struct Shown {
    lines: Vec<Words>,
    /// What the lines say, so the point knows when they changed.
    version: u64,
    summary: Rc<Result<Summary, String>>,
}

impl PartialEq for Shown {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version && Rc::ptr_eq(&self.summary, &other.summary)
    }
}

/// One line of words: a total, a host that did not answer, or a legend
/// entry in its colour.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Words {
    row: Row,
    /// The words, as `/` finds them.
    text: String,
    /// A legend entry's cells.
    entry: Option<Entry>,
    color: Option<String>,
    /// Said quietly, as a host that did not answer is.
    quiet: bool,
    /// The Claude account the row reports, which `enter` switches to, as
    /// `switch claude account` takes it: `host/account` with several
    /// hosts attached.
    account: Option<String>,
}

/// A legend entry's cells ([`rho_agents_client::usage::Legend`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Entry {
    active: bool,
    name: String,
    value: String,
}

/// What `chart` says from what the hosts answered.
fn shown(desk: Desk, chart: UsageChart) -> Shown {
    let named = Named(
        desk.frame
            .hosts()
            .into_iter()
            .map(|host| (host.id, host.name))
            .collect(),
    );
    let answers = desk.answers.read();
    let quotas = quotas(desk);
    let summary = {
        let quotas = quotas.read();
        let quota = quotas.has_history().then(|| {
            (
                quotas.merged_history(&named),
                quotas.active_accounts(&named),
            )
        });
        charts::summarize(
            chart,
            &charts::Answers {
                quota,
                usage: &answers.usage,
                attached_hosts: named.0.len(),
            },
            now_ms(),
            COLUMNS,
        )
    };
    let header = charts::header(summary.as_ref().map_err(String::as_str));
    let legend = summary.as_ref().map_or(&[][..], Summary::legend);
    let online: Vec<HostId> = desk
        .frame
        .hosts()
        .into_iter()
        .filter(|host| host.status == HostStatus::Online)
        .map(|host| host.id)
        .collect();
    let unanswered = no_answer(&answers.failed, chart, &named.0, &online);
    let lines: Vec<Words> = header
        .into_iter()
        .enumerate()
        .map(|(index, text)| Words {
            row: Row::Header(index),
            text,
            entry: None,
            color: None,
            quiet: false,
            account: None,
        })
        .chain(unanswered.into_iter().map(|text| Words {
            row: Row::NoAnswer(text.clone()),
            text,
            entry: None,
            color: None,
            quiet: true,
            account: None,
        }))
        .chain(legend.iter().map(|entry| Words {
            row: Row::Legend(entry.color),
            text: entry.words(),
            entry: Some(Entry {
                active: entry.active,
                name: entry.name.clone(),
                value: entry.value.clone(),
            }),
            color: Some(css(entry.color)),
            quiet: false,
            account: entry.claude_account.clone(),
        }))
        .collect();
    let mut hasher = std::hash::DefaultHasher::new();
    lines.hash(&mut hasher);
    Shown {
        lines,
        version: hasher.finish(),
        summary: Rc::new(summary),
    }
}

/// A row for each host that answered `chart` with an error and is still
/// attached and online, in the order the hosts are named:
/// `lab · no answer: no such method`. An away host is said in the status
/// bar, not here.
fn no_answer(
    failed: &HashMap<(HostId, UsageChart), String>,
    chart: UsageChart,
    hosts: &[(HostId, String)],
    online: &[HostId],
) -> Vec<String> {
    hosts
        .iter()
        .filter(|(host, _)| online.contains(host))
        .filter_map(|(host, name)| {
            let error = failed.get(&(*host, chart))?;
            Some(format!("{name} · no answer: {}", one_line(error)))
        })
        .collect()
}

/// The first line of `text`.
fn one_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// A line of words above the legend, or a host that did not answer, lit
/// as an editor's current line when the point is on it.
#[component]
fn Line(text: String, quiet: bool, picked: bool) -> Element {
    let class = match (picked, quiet) {
        (true, true) => "line picked quiet",
        (true, false) => "line picked",
        (false, true) => "line quiet",
        (false, false) => "line",
    };
    rsx! {
        div { class, "{text}" }
    }
}

/// A legend entry in its colour: the star of an account a host's agents
/// run on, in a slot every row keeps, its name and its value, each a cell
/// of the legend's own column, the row lit when the point is on it. An
/// account's row is one `f` labels ([`rho_gui_content::PICK`]), in the
/// star's slot.
#[component]
fn LegendRow(
    entry: Entry,
    color: Option<String>,
    picked: bool,
    account: Option<String>,
) -> Element {
    let style = color.map_or_else(String::new, |color| format!("color: {color}"));
    let lit = if picked { " picked" } else { "" };
    let star = if entry.active { "★" } else { "" };
    rsx! {
        div { class: "star{lit}", style: style.clone(), "data-pick": account, "{star}" }
        div { class: "name{lit}", style: style.clone(), "{entry.name}" }
        div { class: "value{lit}", style, "{entry.value}" }
    }
}

/// The picture: values down the left, the chart, and the days under it.
/// The picture of `summary`, `height` tall once the room for it is
/// measured.
fn picture(summary: &Summary, height: Option<f64>) -> Element {
    let (labels, midnights, marks) = marks(summary);
    let widget = CustomWidgetAttr::new(Picture::new(marks));
    let days = day_labels(&midnights);
    let style = height
        .map(|height| format!("height: {height}px"))
        .unwrap_or_default();
    rsx! {
        div { class: "picture", style,
            div { class: "values",
                for label in labels {
                    div { "{label}" }
                }
            }
            div { class: "plot",
                object { class: "drawing", "data": widget }
                div { class: "days",
                    for day in days {
                        span {
                            style: "left: min(calc(100% - {day.width}px), max(0px, calc({day.x * 100.0}% - {day.width / 2.0}px)))",
                            "{day.words}"
                        }
                    }
                }
            }
        }
    }
}

/// What the picture of `summary` draws: the values down its left, its
/// midnights, and its marks, back to front.
fn marks(summary: &Summary) -> (Vec<String>, Vec<DayMark>, Vec<Mark>) {
    let rows = |marks: &mut Vec<Mark>, rows: &mut dyn Iterator<Item = f32>| {
        marks.extend(rows.map(Mark::Row));
    };
    let columns = |marks: &mut Vec<Mark>, midnights: &[DayMark]| {
        marks.extend(midnights.iter().map(|mark| Mark::Column(mark.x)));
    };
    match summary {
        Summary::Quota(quota) => {
            let mut marks = Vec::new();
            columns(&mut marks, &quota.midnights);
            rows(&mut marks, &mut (0..=10).map(|step| step as f32 / 10.0));
            for line in &quota.lines {
                for segment in &line.segments {
                    marks.push(Mark::Line {
                        points: segment.clone(),
                        color: paint(line.color),
                    });
                }
            }
            (
                vec!["100%".to_owned(), "50%".to_owned(), "0%".to_owned()],
                quota.midnights.clone(),
                marks,
            )
        }
        Summary::Cost(cost) => {
            let columns_at: Vec<(f32, [f32; MODEL_BANDS.len()])> = cost
                .columns
                .iter()
                .map(|(x, dollars)| (*x, dollars.map(|value| 1.0 - (value / cost.total) as f32)))
                .collect();
            let mut marks = bands(&columns_at);
            rows(&mut marks, &mut (0..=4).map(|step| step as f32 / 4.0));
            columns(&mut marks, &cost.midnights);
            (
                vec![
                    dollars(cost.total),
                    dollars(cost.total / 2.0),
                    "$0".to_owned(),
                ],
                cost.midnights.clone(),
                marks,
            )
        }
        Summary::Share(share) => {
            let columns_at: Vec<(f32, [f32; MODEL_BANDS.len()])> = share
                .columns
                .iter()
                .map(|(x, heights)| (*x, heights.map(|height| 1.0 - height)))
                .collect();
            let mut marks = bands(&columns_at);
            rows(&mut marks, &mut (0..=4).map(|step| step as f32 / 4.0));
            columns(&mut marks, &share.midnights);
            (
                vec!["more".to_owned(), String::new(), "less".to_owned()],
                share.midnights.clone(),
                marks,
            )
        }
        Summary::AgentCost(cost) => {
            let mut marks = Vec::new();
            rows(&mut marks, &mut cost.grid.iter().copied());
            columns(&mut marks, &cost.midnights);
            // The three costs can coincide (one agent): typical cost is
            // drawn last, in front.
            for (entry, points) in cost.legend.iter().zip(&cost.curves).rev() {
                marks.push(Mark::Line {
                    points: points.clone(),
                    color: paint(entry.color),
                });
            }
            (cost.ticks.clone(), cost.midnights.clone(), marks)
        }
    }
}

/// The stacked bands of a cumulative chart, back to front: each is filled
/// between its own line and the one under it, the first down to the foot.
fn bands<const N: usize>(columns: &[(f32, [f32; N])]) -> Vec<Mark> {
    let (Some(first), Some(last)) = (columns.first(), columns.last()) else {
        return Vec::new();
    };
    MODEL_BANDS
        .iter()
        .enumerate()
        .take(N)
        .map(|(index, (_, band))| {
            let outline = match index {
                0 => std::iter::once((first.0, 1.0))
                    .chain(columns.iter().map(|(x, heights)| (*x, heights[0])))
                    .chain(std::iter::once((last.0, 1.0)))
                    .collect(),
                _ => columns
                    .iter()
                    .map(|(x, heights)| (*x, heights[index]))
                    .chain(
                        columns
                            .iter()
                            .rev()
                            .map(|(x, heights)| (*x, heights[index - 1])),
                    )
                    .collect(),
            };
            Mark::Area {
                outline,
                color: paint(*band).with_alpha(0.72),
            }
        })
        .collect()
}

/// A day named under the picture: its midnight across the picture, and
/// about how wide its name is in pixels.
#[derive(Debug, PartialEq)]
struct Day {
    x: f32,
    width: f32,
    words: String,
}

/// Where the day names go: under each midnight over a week, every fifth
/// over a month, each centred on its line, and none that would sit on the
/// one before it in a picture [`WIDTH`] wide.
fn day_labels(midnights: &[DayMark]) -> Vec<Day> {
    let month = midnights.len() > 7;
    let stride = if month { 5 } else { 1 };
    let mut after_previous = 0.0;
    midnights
        .iter()
        .step_by(stride)
        .filter_map(|mark| {
            let at = jiff::Timestamp::from_millisecond(mark.at_ms as i64).ok()?;
            let at = at.to_zoned(jiff::tz::TimeZone::UTC);
            let words = at.strftime(if month { "%b %-d" } else { "%a" }).to_string();
            // Rho's font is near enough 0.6 em per letter at 13 px.
            let width = words.chars().count() as f32 * 7.8;
            let left = (WIDTH * mark.x - width / 2.0).clamp(0.0, WIDTH - width);
            (left >= after_previous).then(|| {
                after_previous = left + width + 4.0;
                Day {
                    x: mark.x,
                    width,
                    words,
                }
            })
        })
        .collect()
}

/// Each series in the colour rho-gui drew it in: the models in the theme's
/// terminal colours, Claude in its own orange, and the accounts in a
/// palette of their own.
fn paint(color: SeriesColor) -> Color {
    // Two accounts of one model are numbered one after the other
    // (`fable/home`, `fable/work`), so each colour is far round the hue
    // circle from the one before it: cyan, amber, violet, lime, blue,
    // emerald.
    const AUTH: [[u8; 3]; 6] = [
        [0x22, 0xd3, 0xee],
        [0xfb, 0xbf, 0x24],
        [0xa7, 0x8b, 0xfa],
        // Lime, not rose: an account's colour never reads as `failed`.
        [0xa3, 0xe6, 0x35],
        [0x60, 0xa5, 0xfa],
        [0x34, 0xd3, 0x99],
    ];
    // Rho OKSolar P3's `terminal.ansi.*`.
    let oklch = |l: f32, c: f32, h: f32| -> Color {
        OpaqueColor::<Oklch>::new([l, c, h])
            .convert()
            .with_alpha(1.0)
    };
    match color {
        SeriesColor::Fable => Color::from_rgb8(0xd9, 0x77, 0x57),
        SeriesColor::Gpt | SeriesColor::P50 => oklch(0.67, 0.100, 185.0),
        SeriesColor::Astra => oklch(0.66, 0.120, 135.0),
        SeriesColor::Opus => oklch(0.66, 0.100, 305.0),
        SeriesColor::Terra | SeriesColor::P90 => oklch(0.70, 0.120, 95.0),
        SeriesColor::Luna => oklch(0.65, 0.120, 245.0),
        SeriesColor::P99 => oklch(0.64, 0.135, 25.0),
        SeriesColor::Auth(index) => {
            let [r, g, b] = AUTH[index % AUTH.len()];
            Color::from_rgb8(r, g, b)
        }
    }
}

fn css(color: SeriesColor) -> String {
    let [r, g, b, _] = paint(color).to_rgba8().to_u8_array();
    format!("#{r:02x}{g:02x}{b:02x}")
}

const CSS: &str = r#"
.chart { position: absolute; top: 0; left: 0; right: 0; bottom: 0; background: var(--reading-surface); overflow: hidden; }
.chart .heading {
  position: absolute; top: 0; height: var(--top-row); line-height: var(--top-row);
  left: max(24px, calc(50% - 64ch)); right: calc(50% + 117px);
  white-space: nowrap; overflow: hidden;
}
.chart .title { color: var(--title); }
.chart .context { color: var(--quiet); white-space: pre; }
.chart .sheet {
  position: absolute; top: calc(var(--top-row) + 14px); bottom: 0;
  left: max(24px, calc(50% - 64ch)); right: max(24px, calc(50% - 64ch));
  display: flex; flex-direction: column;
}
.chart .line { flex: none; white-space: pre; }
.chart .line.quiet { color: var(--quiet); }
/* The legend: a star's slot every row keeps, the names, and the values
   lined up `2ch` after the longest name. */
.chart .legend { flex: none; display: grid; grid-template-columns: 1.5em auto 1fr; }
.chart .legend .star, .chart .legend .name, .chart .legend .value { white-space: pre; }
.chart .legend .value { padding-left: 2ch; }
/* The row the point is on, lit as a Read surface's current line, with no
   cursor of its own. */
.chart .picked { background: var(--soft-divider); }
/* What the words leave: the picture takes its whole rows, a row below
   the last of the words. */
.chart .room { flex: 1 1 0; min-height: 0; position: relative; margin-top: var(--row); }
.chart .room .row { position: absolute; top: 0; left: 0; width: 0; height: var(--row); }
/* The grid ends where the words do, at the sheet's right edge, as the
   lit row does. */
.chart .picture {
  height: 100%; min-height: 242px; display: flex; padding: 0 0 4px 8px; box-sizing: border-box;
  font-size: 13px; line-height: 16px; color: var(--quiet);
}
/* Each value is centred on its rule: the first on the top one, half a
   label above the drawing, the last on the foot, which is drawn a pixel
   inside it, above the days (16 px and their 4 px gap) under it. */
.chart .values {
  flex: none; padding-right: 8px; margin: -8px 0 13px;
  display: flex; flex-direction: column; justify-content: space-between; align-items: flex-end;
}
.chart .plot { flex: 1 1 0; min-width: 0; display: flex; flex-direction: column; }
.chart .drawing { display: block; flex: 1 1 0; width: 100%; min-height: 0; }
.chart .days { flex: none; position: relative; height: 16px; margin-top: 4px; }
.chart .days span { position: absolute; top: 0; white-space: nowrap; }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    /// In view, a chart asks every host once, then only one that came
    /// back; another window asks every host again. Kept behind another
    /// screen it asks nothing, and back in view it asks every host again,
    /// though nothing changed while it was away.
    #[test]
    fn a_chart_asks_every_host_again_as_it_comes_back_into_view() {
        let (lab, reef) = (HostId(1), HostId(2));
        let both = [lab, reef];
        let chart = UsageChart::FIRST;
        let mut asked = Asked::default();
        assert_eq!(asked.asks(chart, vec![lab], true, &both), both);
        assert_eq!(asked.asks(chart, vec![lab], true, &both), [], "nothing new");
        assert_eq!(
            asked.asks(chart, vec![lab, reef], true, &both),
            [reef],
            "reef is back"
        );
        assert_eq!(
            asked.asks(chart.other_window(), vec![lab, reef], true, &both),
            both
        );
        assert_eq!(
            asked.asks(chart, vec![lab, reef], false, &both),
            [],
            "hidden"
        );
        assert_eq!(
            asked.asks(chart, vec![lab, reef], true, &both),
            both,
            "back in view"
        );
    }

    fn midnight(x: f32, at: &str) -> DayMark {
        DayMark {
            at_ms: at.parse::<jiff::Timestamp>().unwrap().as_millisecond() as u64,
            x,
        }
    }

    /// A host that answered this chart with an error is one quiet row,
    /// while it is online and until it answers; one away is the status
    /// bar's to say, and another chart's error is not this chart's.
    #[test]
    fn a_host_that_did_not_answer_is_a_row_of_its_own() {
        let (lab, home, desk) = (HostId(1), HostId(2), HostId(3));
        let hosts = [
            (lab, "lab".to_owned()),
            (home, "home".to_owned()),
            (desk, "desk".to_owned()),
        ];
        let mut answers = Answers::default();
        let chart = UsageChart::FIRST;
        answers.answered(lab, chart, Some("no such method\nat line 3".to_owned()));
        answers.answered(home, chart, Some("timed out".to_owned()));
        answers.answered(desk, chart.other_window(), Some("busy".to_owned()));
        let online = [lab, desk];
        assert_eq!(
            no_answer(&answers.failed, chart, &hosts, &online),
            ["lab · no answer: no such method"]
        );
        answers.answered(lab, chart, None);
        assert!(no_answer(&answers.failed, chart, &hosts, &online).is_empty());
    }

    /// The point steps a row at a time among the rows that take it, and
    /// stays on the first and the last of them: `k` never puts it on the
    /// words above them.
    #[test]
    fn the_point_stays_among_the_rows() {
        let lines = [
            line(Row::Header(0), "$3 estimated API cost"),
            line(Row::NoAnswer("lab".to_owned()), "lab · no answer"),
            line(Row::Legend(SeriesColor::Opus), "opus"),
            line(Row::Legend(SeriesColor::Fable), "fable"),
        ];
        assert_eq!(line_of(&lines, None), Some(1), "the first row");
        assert_eq!(moved(&lines, Some(1), true), Some(2));
        assert_eq!(moved(&lines, Some(3), true), Some(3), "the last holds it");
        assert_eq!(moved(&lines, Some(2), false), Some(1));
        assert_eq!(
            moved(&lines, Some(1), false),
            Some(1),
            "the first row holds it"
        );
        let words = &lines[..1];
        assert_eq!(line_of(words, None), None, "words alone take no point");
        assert_eq!(moved(words, None, false), None);
    }

    fn line(row: Row, text: &str) -> Words {
        Words {
            row,
            text: text.to_owned(),
            entry: None,
            color: None,
            quiet: false,
            account: None,
        }
    }

    /// The point stays on the row it reports as its words change with a
    /// live update, even when a row above it comes or goes; once its row
    /// is gone it is back on the first row.
    #[test]
    fn the_point_stays_on_its_row_as_the_words_change() {
        let opus = Row::Legend(SeriesColor::Opus);
        let before = [
            line(Row::Header(0), "2 accounts"),
            line(Row::Legend(SeriesColor::Auth(0)), "gpt/work  50% left"),
            line(opus.clone(), "opus  40% left"),
        ];
        assert_eq!(line_of(&before, Some(&opus)), Some(2));
        let after = [
            line(Row::Header(0), "2 accounts"),
            line(
                Row::NoAnswer("lab · no answer".to_owned()),
                "lab · no answer",
            ),
            line(Row::Legend(SeriesColor::Auth(0)), "gpt/work  49% left"),
            line(opus.clone(), "opus  39% left"),
        ];
        assert_eq!(
            line_of(&after, Some(&opus)),
            Some(3),
            "on opus, a row lower"
        );
        assert_eq!(
            line_of(&after[..3], Some(&opus)),
            Some(1),
            "opus is gone: the first row"
        );
    }

    /// A week names every day under its midnight, and a name that would
    /// sit on the one before is left out.
    #[test]
    fn a_week_names_its_days_and_none_sits_on_another() {
        let days = day_labels(&[
            midnight(0.0, "2026-11-23T00:00:00Z"),
            midnight(0.5, "2026-11-24T00:00:00Z"),
            midnight(0.505, "2026-11-25T00:00:00Z"),
            midnight(1.0, "2026-11-26T00:00:00Z"),
        ]);
        let words: Vec<&str> = days.iter().map(|day| day.words.as_str()).collect();
        assert_eq!(words, ["Mon", "Tue", "Thu"]);
        assert_eq!(days[2].x, 1.0, "the last is under its own midnight");
    }

    /// Over a month every fifth midnight is named, by date.
    #[test]
    fn a_month_names_every_fifth_midnight_by_date() {
        let marks: Vec<DayMark> = (0..30)
            .map(|day| DayMark {
                at_ms: (1_795_000_000_000u64 / 86_400_000 + day) * 86_400_000,
                x: day as f32 / 30.0,
            })
            .collect();
        let days = day_labels(&marks);
        assert_eq!(days.len(), 6);
        assert!(days.iter().all(|day| day.words.contains(' ')), "{days:?}");
    }

    /// Two accounts numbered one after the other, as two of one model
    /// are, never share a family of hue: `fable/home` and `fable/work`
    /// read apart, not as cyan beside blue.
    #[test]
    fn accounts_side_by_side_take_far_apart_hues() {
        let hue = |index| {
            let [_, _, hue, _] = paint(SeriesColor::Auth(index))
                .convert::<Oklch>()
                .components;
            hue
        };
        for index in 0..5 {
            let apart = (hue(index) - hue(index + 1)).rem_euclid(360.0);
            let apart = apart.min(360.0 - apart);
            assert!(
                apart > 60.0,
                "accounts {index} and {} are {apart}° apart",
                index + 1
            );
        }
    }

    /// The first band is filled down to the foot of the picture; each
    /// one after it between its own line and the one under it.
    #[test]
    fn each_band_lies_on_the_one_under_it() {
        let columns = [
            (0.0, [0.8, 0.5, 0.5, 0.5, 0.5, 0.2]),
            (1.0, [0.6, 0.4, 0.4, 0.4, 0.4, 0.1]),
        ];
        let bands = bands(&columns);
        assert_eq!(bands.len(), MODEL_BANDS.len());
        let Mark::Area { outline, .. } = &bands[0] else {
            panic!("a band is an area");
        };
        assert_eq!(outline, &[(0.0, 1.0), (0.0, 0.8), (1.0, 0.6), (1.0, 1.0)]);
        let Mark::Area { outline, .. } = &bands[1] else {
            panic!("a band is an area");
        };
        assert_eq!(outline, &[(0.0, 0.5), (1.0, 0.4), (1.0, 0.6), (0.0, 0.8)]);
    }
}
