//! A workset's transcript (`agents.screen Transcript`): what happened in
//! the work and on what brief. The top-left says what the work is called,
//! its project and runtime, and what its agents do with how many errors
//! since their last good step; the sheet holds the brief once, then every
//! step in order, nothing shortened, laid out as rho-gui's transcript was.
//!
//! The cursor is on one step; with none chosen it follows the newest.
//! `j`/`k`, `g`/`G`, `ctrl-d`/`ctrl-u` move it, `]e`/`[e` go to the next
//! or previous error, `/` searches and `n`/`N` find again. A transcript
//! opened at a message lands on the step that wrote it, else on the last
//! error when the work is in trouble, else on the newest step.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use dioxus_native::prelude::*;
use rho_agent_types::{Activity, ChatSeq, MessageId, Rewind};
use rho_agents_client::address::{Scope, ScopeAddress as _};
use rho_agents_client::state::{UiBlock, UiToolStatus};
use rho_agents_client::steering::pressing;
use rho_agents_client::steps;
use rho_agents_client::work_name::transcript_heading;
use rho_gui_frame::{
    Behaviour, CardHere, Command, Frame, HostView, Keyed, Mode, Prompt, ScreenProps, Target,
    use_frame, use_screen,
};
use rho_agent_hosts::hosts::HostStatus;

use crate::lines::{self, Captions, Kind, Step};
use crate::model::Model;
use crate::naming::Names;
use crate::screen::{Move, Scroller};
use crate::steer::{self, Ask, REWIND_AGENT_TO_HERE};

/// How the heading's marker reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Quiet,
    Attention,
    Failed,
}

/// What the screen draws, read from the model, the directory and the mail.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    title: String,
    context: Vec<String>,
    /// `working · 2 errors`.
    marker: Option<(String, Tone)>,
    brief: Option<String>,
    steps: Vec<Step>,
    /// Some call still runs, so its time counts up.
    running: bool,
    /// The work is in trouble: it opens on its last error.
    trouble: bool,
    /// Why there are no steps to show yet.
    waiting: Option<String>,
    /// Where a transcript opened at a message lands: the step, or `None`
    /// once the host has read the log again and it holds no such step.
    landing: Option<Option<usize>>,
}

/// The words the steps need from the directory and the mail.
struct Said<'a> {
    names: &'a Names<'a>,
    lead: rho_agent_types::AgentId,
    written: HashMap<(MessageId, Option<ChatSeq>), String>,
}

impl Captions for Said<'_> {
    fn agent(&self, agent: rho_agent_types::AgentId) -> String {
        self.names.work_name(agent).agent()
    }

    fn delivery(&self, message: MessageId) -> Option<String> {
        self.names.delivery(self.lead, message)
    }

    fn write(&self, message: MessageId, version: Option<ChatSeq>) -> Option<String> {
        self.written.get(&(message, version)).cloned()
    }
}

fn shown(model: Model, names: &Names, hosts: &[HostView], scope: Scope, now_ms: u64) -> Shown {
    let map = names.map;
    let agents = model.agents.read();
    let Some((lead, members)) = map.scope_agents(scope) else {
        let waiting = if map.unlisted_hosts().is_empty() {
            "the work is on no attached host"
        } else {
            "loading the work…"
        };
        return Shown {
            title: "transcript".to_owned(),
            context: Vec::new(),
            marker: None,
            brief: None,
            steps: Vec::new(),
            running: false,
            trouble: false,
            waiting: Some(waiting.to_owned()),
            landing: None,
        };
    };
    let runtime = map.agent_spec(lead).map(|spec| spec.runtime_label());
    let heading = transcript_heading(
        &names.work_name(lead),
        matches!(scope, Scope::Agent(_)),
        runtime.as_deref(),
    );
    let activity = members
        .iter()
        .filter_map(|agent| map.agent_facts(*agent).runtime)
        .map(|heard| heard.state.activity())
        .min_by_key(|activity| pressing(*activity));
    let view = agents.view(&scope);
    let blocks: &[std::sync::Arc<UiBlock>] = view.map_or(&[], |view| &view.blocks);
    let errors = steps::current_errors(blocks);
    let marker = activity.map(|activity| {
        let tone = match pressing(activity) {
            0 => Tone::Failed,
            1 => Tone::Attention,
            _ if errors != 0 => Tone::Failed,
            _ => Tone::Quiet,
        };
        let words = match errors {
            0 => activity.word().to_owned(),
            1 => format!("{} · 1 error", activity.word()),
            _ => format!("{} · {errors} errors", activity.word()),
        };
        (words, tone)
    });
    let trouble = activity.is_some_and(|activity| pressing(activity) < pressing(Activity::Working))
        && errors != 0;
    let endpoint = names.endpoint(lead);
    let writes: HashSet<(MessageId, Option<ChatSeq>)> = blocks
        .iter()
        .filter_map(|block| match &**block {
            UiBlock::MailWritten { message, version } => Some((*message, *version)),
            _ => None,
        })
        .collect();
    let written = match (names.mail, endpoint) {
        (Some(mail), Some(endpoint)) if !writes.is_empty() => mail
            .written_mail(endpoint, &writes)
            .into_iter()
            .map(|(key, written)| (key, written.caption()))
            .collect(),
        _ => HashMap::new(),
    };
    let said = Said {
        names,
        lead,
        written,
    };
    let steps = lines::steps(blocks, now_ms, &said);
    let running = steps.iter().any(|step| {
        matches!(
            step.kind,
            Kind::Call {
                status: UiToolStatus::Running,
                ..
            }
        )
    });
    let landing = model.landing(scope).and_then(|landing| {
        let mail = names.mail?.chat(landing.endpoint)?.message(landing.mail)?;
        match steps::mail_block(blocks, mail) {
            Some(block) => Some(lines::at_block(&steps, block)),
            None if landing.read => Some(None),
            None => None,
        }
    });
    let waiting = match view {
        None => Some(away(names, hosts, lead).unwrap_or_else(|| "loading the transcript…".to_owned())),
        Some(_) if steps.is_empty() => Some("nothing has run yet".to_owned()),
        Some(_) => None,
    };
    Shown {
        title: heading.title,
        context: heading.context,
        marker,
        brief: names.brief(lead),
        steps,
        running,
        trouble,
        waiting,
        landing,
    }
}

/// `lab away` while the work's host is not online.
fn away(names: &Names, hosts: &[HostView], lead: rho_agent_types::AgentId) -> Option<String> {
    let host = names.map.host_of_agent(lead)?;
    let view = hosts.iter().find(|view| view.id == host)?;
    (view.status != HostStatus::Online).then(|| format!("{} away", view.name))
}

/// Moves the cursor to a step and keeps it in view; `None` follows the
/// newest.
fn go(mut cursor: Signal<Option<usize>>, scroller: Scroller, at: Option<usize>) {
    cursor.set(at);
    match at {
        Some(at) => scroller.reveal(&format!("step-{at}")),
        None => scroller.to_end(),
    }
}

#[allow(non_snake_case)]
pub fn TranscriptScreen(ScreenProps { address }: ScreenProps) -> Element {
    let frame = use_frame();
    let model = use_hook(|| frame.published::<Model>().expect("the agents model is published"));
    let scope = use_hook(|| Scope::from_address(&address));
    let Some(scope) = scope else {
        return rsx! { div { class: "gone", "nothing is at {address}" } };
    };
    use_effect(move || model.show(scope));
    use_drop(move || model.hide(scope));
    let mut tick = use_signal(|| 0u64);
    let shown = use_memo(move || {
        let _ = tick();
        let map = model.map.read();
        let mail = crate::mailbox(frame);
        let mail = mail.as_ref().map(|mail| mail.read());
        let names = Names {
            map: &map,
            mail: mail.as_deref(),
        };
        shown(model, &names, &frame.hosts(), scope, rho_agents_client::now_ms())
    });
    let cursor = use_signal(|| None::<usize>);
    let query = use_signal(String::new);
    let bracket = use_signal(|| None::<char>);
    let mut landed = use_signal(|| false);
    let scroller = Scroller::use_new();

    // A running call's time counts up while the screen is in view.
    let here = use_screen(move || {
        Behaviour::new()
            .keys(move |key, mode| {
                if mode != Mode::Normal {
                    return Keyed::Passed;
                }
                keys(frame, key, shown, cursor, query, bracket, scroller)
            })
            .card(|| CardHere::Inspected)
            .commands(move || here_commands(frame, model, scope, shown, cursor))
    });
    use_hook(move || {
        spawn(async move {
            loop {
                let _ = frame
                    .runtime()
                    .spawn(async { tokio::time::sleep(Duration::from_secs(1)).await })
                    .await;
                if here.shown() && shown.peek().running {
                    tick += 1;
                }
            }
        });
    });

    // Where it opens, once it has steps; a message it was opened at, as
    // soon as its step is read.
    use_effect(move || {
        let shown = shown.read();
        match shown.landing {
            Some(Some(at)) => {
                model.landed(scope);
                landed.set(true);
                go(cursor, scroller, Some(at));
                return;
            }
            Some(None) => {
                model.landed(scope);
                frame.echo("this transcript does not record where the mail was sent");
            }
            None => {}
        }
        if shown.steps.is_empty() {
            return;
        }
        if !*landed.peek() {
            landed.set(true);
            let error = shown
                .trouble
                .then(|| shown.steps.iter().rposition(Step::is_error))
                .flatten();
            go(cursor, scroller, error);
        } else if cursor.peek().is_none() {
            scroller.to_end();
        }
    });

    let shown = shown.read().clone();
    let count = shown.steps.len();
    let at = cursor().map(|at| at.min(count.saturating_sub(1)));
    let current = at.or(count.checked_sub(1));
    let needle = query();
    rsx! {
        div { class: "agents-page",
            div { class: "agents-title",
                span { class: "title", "{shown.title}" }
                for words in shown.context.iter() {
                    span { class: "context", "{words}" }
                }
                if let Some((words, tone)) = &shown.marker {
                    span {
                        class: match tone {
                            Tone::Quiet => "marker",
                            Tone::Attention => "marker attention",
                            Tone::Failed => "marker failed",
                        },
                        "{words}"
                    }
                }
            }
            div { class: "agents-scroll",
                onmounted: move |event| scroller.mounted(event.data()),
                div { class: "agents-column",
                    if let Some(brief) = &shown.brief {
                        div { class: "agents-brief",
                            div { class: "label", "brief" }
                            div { class: "text", "{brief}" }
                        }
                    }
                    if let Some(words) = &shown.waiting {
                        div { class: "agents-quiet", "{words}" }
                    }
                    for (index, step) in shown.steps.iter().enumerate() {
                        StepView {
                            key: "{step.block}",
                            index,
                            step: step.clone(),
                            after: index.checked_sub(1).map(|before| shown.steps[before].kind.clone()),
                            current: Some(index) == current,
                            found: lines::finds(step, &needle),
                            scroller,
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn StepView(
    index: usize,
    step: Step,
    after: Option<Kind>,
    current: bool,
    found: bool,
    scroller: Scroller,
) -> Element {
    let kind = match &step.kind {
        Kind::You => "you",
        Kind::Mail => "mail",
        Kind::Said => "said",
        Kind::Writing => "writing",
        Kind::Agent => "agent",
        Kind::Call { .. } => "call",
        Kind::Notice => "notice",
        Kind::Failure => "failure",
        Kind::Wrote => "wrote",
        Kind::Status => "status",
    };
    let mut class = format!("agents-step {kind}");
    // A new turn, or another agent's work, starts after a blank line.
    let turn = match (&after, &step.kind) {
        (None, _) => false,
        (Some(_), Kind::Agent) => true,
        (Some(before), Kind::You | Kind::Mail | Kind::Status) => {
            !matches!(before, Kind::You | Kind::Mail | Kind::Status)
        }
        _ => false,
    };
    if turn {
        class.push_str(" turn");
    }
    if found {
        class.push_str(" found");
    }
    // The point sits on the step's first letter, as a block.
    let (head, body) = (step.head.clone(), step.body.clone());
    let (point, head, body) = match (current, head.is_empty()) {
        (false, _) => (String::new(), head, body),
        (true, false) => {
            let (first, rest) = split_first(&head);
            (first, rest, body)
        }
        (true, true) => {
            let (first, rest) = split_first(&body);
            (first, head, rest)
        }
    };
    let on_head = current && !step.head.is_empty();
    let on_body = current && step.head.is_empty();
    let head_view = match &step.kind {
        Kind::Mail => {
            let (who, when) = match head.rsplit_once(" · ") {
                Some((who, when)) => (who.to_owned(), format!(" · {when}")),
                None => (head.clone(), String::new()),
            };
            rsx! {
                span { class: "who", if on_head { span { class: "point", "{point}" } } "{who}" }
                span { class: "when", "{when}" }
            }
        }
        Kind::Call { status, took, .. } => {
            let status_class = match status {
                UiToolStatus::Running => "status running",
                UiToolStatus::Success => "status ok",
                UiToolStatus::Error => "status error",
                UiToolStatus::Cancelled => "status cancelled",
                UiToolStatus::Reported | UiToolStatus::Ended => "status quiet",
            };
            let label = rho_agents_client::steps::tool_status_label(*status);
            rsx! {
                span { class: "ran", if on_head { span { class: "point", "{point}" } } "{head}" }
                span { class: "sep", " · " }
                span { class: status_class, "{label}" }
                if !took.is_empty() {
                    span { class: "took", " {took}" }
                }
            }
        }
        _ => rsx! { if on_head { span { class: "point", "{point}" } } "{head}" },
    };
    rsx! {
        div { class,
            onmounted: move |event| scroller.item(format!("step-{index}"), event.data()),
            if !step.head.is_empty() {
                div { class: "head", {head_view} }
            }
            if !step.body.is_empty() {
                div { class: if found { "body match" } else { "body" },
                    if on_body { span { class: "point", "{point}" } }
                    "{body}"
                }
            }
        }
    }
}

/// The first letter of `text` and the rest, for the point's block.
fn split_first(text: &str) -> (String, String) {
    let mut chars = text.chars();
    let first = chars.next().map(String::from).unwrap_or_default();
    (first, chars.as_str().to_owned())
}

/// The screen's keys in `NOR`.
#[allow(clippy::too_many_arguments)]
fn keys(
    frame: Frame,
    key: &KeyboardData,
    shown: Memo<Shown>,
    cursor: Signal<Option<usize>>,
    query: Signal<String>,
    mut bracket: Signal<Option<char>>,
    scroller: Scroller,
) -> Keyed {
    let steps = shown.peek().steps.clone();
    let count = steps.len();
    let from = cursor.peek().unwrap_or(count.saturating_sub(1)).min(count.saturating_sub(1));
    let typed = match key.key() {
        Key::Character(c) if !key.modifiers().ctrl() && !key.modifiers().alt() => Some(c),
        _ => None,
    };
    // `]e` and `[e`.
    if let Some(open) = bracket.take() {
        if typed.as_deref() == Some("e") {
            let back = open == '[';
            let errors = steps.iter().filter(|step| step.is_error()).count();
            match lines::seek(&steps, from, back, Step::is_error) {
                Some(at) => go(cursor, scroller, Some(at)),
                None => frame.echo(match (errors, back) {
                    (0, _) => "no errors",
                    (_, false) => "last error",
                    (_, true) => "first error",
                }),
            }
        }
        return Keyed::Handled;
    }
    match typed.as_deref() {
        Some("]") => {
            bracket.set(Some(']'));
            return Keyed::Handled;
        }
        Some("[") => {
            bracket.set(Some('['));
            return Keyed::Handled;
        }
        Some("/") => {
            frame.ask(Prompt::new("search:", |_| Vec::new(), move |frame, line, _| {
                let mut query = query;
                let line = line.trim().to_owned();
                query.set(line.clone());
                find(frame, shown, cursor, scroller, &line, false);
            }));
            return Keyed::Handled;
        }
        Some(found @ ("n" | "N")) => {
            let line = query.peek().clone();
            if line.is_empty() {
                frame.echo("no search yet: / searches");
            } else {
                find(frame, shown, cursor, scroller, &line, found == "N");
            }
            return Keyed::Handled;
        }
        _ => {}
    }
    if let Some(step) = Move::of(key, 10) {
        if let Some(at) = step.apply(from, count) {
            // On the newest step the cursor follows what comes next.
            go(cursor, scroller, (at + 1 < count).then_some(at));
        }
        return Keyed::Handled;
    }
    Keyed::Passed
}

/// The next (or previous) step from the cursor that holds `query`.
fn find(
    frame: Frame,
    shown: Memo<Shown>,
    cursor: Signal<Option<usize>>,
    scroller: Scroller,
    query: &str,
    back: bool,
) {
    let steps = &shown.peek().steps;
    let count = steps.len();
    let from = cursor.peek().unwrap_or(count.saturating_sub(1));
    let hit = |step: &Step| lines::finds(step, query);
    // Round the end, as Helix does.
    let found = lines::seek(steps, from, back, hit).or_else(|| match back {
        true => (0..count).rev().find(|at| hit(&steps[*at])),
        false => (0..count).find(|at| hit(&steps[*at])),
    });
    match found {
        Some(at) => go(cursor, scroller, Some(at)),
        None => frame.echo(format!("not found: {query}")),
    }
}

/// `rewind agent to here`, on the step under the cursor.
fn here_commands(
    frame: Frame,
    model: Model,
    scope: Scope,
    shown: Memo<Shown>,
    cursor: Signal<Option<usize>>,
) -> Vec<Command> {
    let shown = shown.peek();
    let count = shown.steps.len();
    let Some(step) = cursor
        .peek()
        .or(count.checked_sub(1))
        .and_then(|at| shown.steps.get(at.min(count.saturating_sub(1))))
    else {
        return Vec::new();
    };
    let Some((agent, wpos)) = model.agents.peek().transcripts.told_at(&scope, step.block) else {
        return Vec::new();
    };
    let label = steer::label(frame, model, agent);
    vec![
        Command::new(&REWIND_AGENT_TO_HERE, move |frame, _, _| {
            let rewind: steer::Then =
                Rc::new(move |frame, agent| steer::rewind(frame, model, agent, Rewind::After(wpos)));
            steer::choose(
                frame,
                model,
                &rho_chat::work::Target::One(agent),
                Ask::Agent,
                None,
                steer::reached(model, rewind),
            )
        })
        .target(Target::Here(label))
        .here(),
    ]
}
