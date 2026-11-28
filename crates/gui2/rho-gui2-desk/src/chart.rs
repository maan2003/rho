//! The usage chart (`usage.Chart`): how much allowance each account has
//! left and what the agents have spent, over the last week or month. The
//! words come first, each account's allowance on its own row; the picture
//! is under them, with its values at the left and the days below.
//!
//! The chart asks every attached host for what it draws when it opens,
//! when it switches to another picture or window, and when a host comes
//! back; each answer lands as it comes (`rho_agents_client::charts`).

use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::*;
use rho_agent_hosts::HostId;
use rho_agent_hosts::hosts::HostStatus;
use rho_agents_client::charts::{self, Request, Summary, Usage, UsageChart};
use rho_agents_client::now_ms;
use rho_agents_client::protocol::{AgentCostDistribution, GlobalUsage, QuotaHistory};
use rho_agents_client::quota::{HostNames, Quotas};
use rho_agents_client::remote::AgentsLink;
use rho_agents_client::usage::{DayMark, MODEL_BANDS, SeriesColor, dollars};
use rho_dealer::Addressed as _;
use rho_gui2_frame::{Behaviour, CardHere, Keyed, Mode, ScreenProps, use_screen};

use crate::plot::{Mark, Picture};
use crate::system::Desk;

/// How many points a series is reduced to: about one per pixel across the
/// picture.
const COLUMNS: usize = 960;
/// The picture's width in pixels, for placing the day names under it.
const WIDTH: f32 = 960.0;

/// What the hosts answered for the charts, kept per host.
#[derive(Default)]
pub(crate) struct Answers {
    quotas: Quotas,
    usage: Usage,
}

/// The attached hosts by the names the user gave them.
struct Named(Vec<(HostId, String)>);

impl HostNames for Named {
    fn names(&self) -> Vec<(HostId, String)> {
        self.0.clone()
    }
}

/// Asks every host in `hosts` for what `chart` draws.
fn ask(desk: Desk, chart: UsageChart, hosts: &[(HostId, String)]) {
    for (host, name) in hosts.iter().cloned() {
        let Some(link) = desk.frame.link(host) else {
            continue;
        };
        let link = AgentsLink::new(link);
        let runtime = desk.frame.runtime();
        let mut answers = desk.answers;
        let frame = desk.frame;
        match chart.request(now_ms()) {
            Request::QuotaHistory => {
                let reply = runtime.spawn(link.call(QuotaHistory));
                spawn(async move {
                    match reply.await {
                        Ok(Ok(series)) => answers.write().quotas.set_history(host, series),
                        Ok(Err(error)) => frame.echo(format!("{name}: {error:#}")),
                        Err(_) => {}
                    }
                });
            }
            Request::GlobalUsage { since_ms } => {
                let reply = runtime.spawn(link.call(GlobalUsage { since_ms }));
                spawn(async move {
                    match reply.await {
                        Ok(Ok(series)) => answers.write().usage.record_spend(chart, host, series),
                        Ok(Err(error)) => frame.echo(format!("{name}: {error:#}")),
                        Err(_) => {}
                    }
                });
            }
            Request::AgentCostDistribution { since_ms } => {
                let reply = runtime.spawn(link.call(AgentCostDistribution { since_ms }));
                spawn(async move {
                    match reply.await {
                        Ok(Ok(series)) => answers
                            .write()
                            .usage
                            .record_agent_cost(chart.days, host, series),
                        Ok(Err(error)) => frame.echo(format!("{name}: {error:#}")),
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
    use_screen(move || {
        Behaviour::new()
            .keys(move |key, mode| {
                let (mut chart, mut pending) = (chart, pending);
                if mode != Mode::Normal {
                    return Keyed::Passed;
                }
                let Key::Character(c) = key.key() else {
                    pending.set(None);
                    return Keyed::Passed;
                };
                let held = *pending.peek();
                match (held, c.as_str()) {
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
            .card(|| CardHere::None)
    });
    // The hosts that answer now: a host coming back is asked again, since
    // what was asked while it was away failed.
    let online = use_memo(move || {
        desk.frame
            .hosts()
            .into_iter()
            .filter(|host| host.status == HostStatus::Online)
            .map(|host| (host.id, host.name))
            .collect::<Vec<_>>()
    });
    use_effect(move || {
        let chart = chart();
        let online = online();
        ask(desk, chart, &online);
    });
    let chart = chart();
    let named = Named(
        desk.frame
            .hosts()
            .into_iter()
            .map(|host| (host.id, host.name))
            .collect(),
    );
    let answers = desk.answers.read();
    let summary = {
        let quotas = &answers.quotas;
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
    let header = charts::header(chart, summary.as_ref().map_err(String::as_str));
    let legend: Vec<(String, String)> = summary
        .as_ref()
        .map(|summary| {
            summary
                .legend()
                .iter()
                .map(|entry| (entry.label.clone(), css(entry.color)))
                .collect()
        })
        .unwrap_or_default();
    let picture = summary
        .as_ref()
        .ok()
        .filter(|summary| summary.has_picture())
        .map(picture);
    rsx! {
        style { {CSS} }
        div { class: "chart",
            div { class: "heading",
                span { class: "title", "usage" }
                span { class: "context", "  {chart.chart.title()}  {chart.days.count()}d" }
            }
            div { class: "sheet",
                for line in header {
                    div { class: "line", "{line}" }
                }
                for (label, color) in legend {
                    div { class: "line", style: "color: {color}", "{label}" }
                }
                if let Some(picture) = picture {
                    {picture}
                }
            }
        }
    }
}

/// The picture: values down the left, the chart, and the days under it.
fn picture(summary: &Summary) -> Element {
    let (labels, midnights, marks) = marks(summary);
    let widget = CustomWidgetAttr::new(Picture::new(marks));
    let days = day_labels(&midnights);
    rsx! {
        div { class: "picture",
            div { class: "values",
                for label in labels {
                    div { "{label}" }
                }
            }
            div { class: "plot",
                object { class: "drawing", "data": widget }
                div { class: "days",
                    for (left, day) in days {
                        span { style: "left: {left}px", "{day}" }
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

/// Where the day names go: under each midnight over a week, every fifth
/// over a month, each centred on its line and none past the ends.
fn day_labels(midnights: &[DayMark]) -> Vec<(f32, String)> {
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
            // Rho's font is near enough 0.6 em per letter at 11 px.
            let width = words.chars().count() as f32 * 7.0;
            let left = (WIDTH * mark.x - width / 2.0).clamp(0.0, WIDTH - width);
            (left >= after_previous).then(|| {
                after_previous = left + width + 4.0;
                (left, words)
            })
        })
        .collect()
}

/// Each series in the colour it is drawn in. The models have the
/// terminal palette's colours, and Claude's own orange.
fn rgb(color: SeriesColor) -> [u8; 3] {
    const AUTH: [[u8; 3]; 6] = [
        [0x22, 0xd3, 0xee],
        [0x60, 0xa5, 0xfa],
        [0xa7, 0x8b, 0xfa],
        [0x34, 0xd3, 0x99],
        [0xfb, 0xbf, 0x24],
        [0xfb, 0x71, 0x85],
    ];
    match color {
        SeriesColor::Fable => [0xd9, 0x77, 0x57],
        SeriesColor::Gpt | SeriesColor::P50 => [0x2a, 0xa1, 0x98],
        SeriesColor::Astra => [0x85, 0x99, 0x00],
        SeriesColor::Opus => [0xd3, 0x36, 0x82],
        SeriesColor::Terra | SeriesColor::P90 => [0xb5, 0x89, 0x00],
        SeriesColor::Luna => [0x26, 0x8b, 0xd2],
        SeriesColor::P99 => [0xdc, 0x32, 0x2f],
        SeriesColor::Auth(index) => AUTH[index % AUTH.len()],
    }
}

fn paint(color: SeriesColor) -> peniko::Color {
    let [r, g, b] = rgb(color);
    peniko::Color::from_rgb8(r, g, b)
}

fn css(color: SeriesColor) -> String {
    let [r, g, b] = rgb(color);
    format!("#{r:02x}{g:02x}{b:02x}")
}

const CSS: &str = r#"
.chart { position: absolute; top: 0; left: 0; right: 0; bottom: 0; background: var(--reading-surface); overflow: hidden; }
.chart .heading {
  position: absolute; top: 0; height: var(--top-row); line-height: var(--top-row);
  left: max(26px, calc(50% - 64ch)); right: calc(50% + 117px);
  white-space: nowrap; overflow: hidden;
}
.chart .title { color: var(--title); }
.chart .context { color: var(--quiet); white-space: pre; }
.chart .sheet {
  position: absolute; top: calc(var(--top-row) + 14px); bottom: 0;
  left: max(26px, calc(50% - 64ch)); right: max(26px, calc(50% - 64ch));
}
.chart .line { white-space: pre; }
.chart .picture { display: flex; margin-top: var(--row); font-size: 11px; line-height: 14px; color: var(--quiet); }
.chart .values {
  height: 300px; padding-right: 8px; flex: none;
  display: flex; flex-direction: column; justify-content: space-between; align-items: flex-end;
}
.chart .plot { flex: none; width: 960px; }
.chart .drawing { display: block; width: 960px; height: 300px; }
.chart .days { position: relative; height: 18px; margin-top: 4px; }
.chart .days span { position: absolute; top: 0; white-space: nowrap; }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn midnight(x: f32, at: &str) -> DayMark {
        DayMark {
            at_ms: at.parse::<jiff::Timestamp>().unwrap().as_millisecond() as u64,
            x,
        }
    }

    /// A week names every day under its midnight; nothing runs off either
    /// end, and a name that would sit on the one before is left out.
    #[test]
    fn a_week_names_its_days_and_none_run_off_the_ends() {
        let days = day_labels(&[
            midnight(0.0, "2026-11-23T00:00:00Z"),
            midnight(0.5, "2026-11-24T00:00:00Z"),
            midnight(0.505, "2026-11-25T00:00:00Z"),
            midnight(1.0, "2026-11-26T00:00:00Z"),
        ]);
        let words: Vec<&str> = days.iter().map(|(_, day)| day.as_str()).collect();
        assert_eq!(words, ["Mon", "Tue", "Thu"]);
        assert_eq!(days[0].0, 0.0, "the first starts at the left edge");
        assert_eq!(days[2].0, WIDTH - 21.0, "the last ends at the right edge");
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
        assert!(days.iter().all(|(_, day)| day.contains(' ')), "{days:?}");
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
