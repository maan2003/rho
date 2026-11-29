//! A workset's transcript (`agents.screen Transcript`): what happened in
//! the work and on what brief. The top-left says what the work is called,
//! its project and runtime, and what its agents do with how many errors
//! since their last good step; the sheet holds the brief once, then every
//! step in order, nothing shortened, laid out as rho-gui's transcript was.
//!
//! The point reads the text with Helix's keys as rho-gui's transcript
//! buffer did ([`rho_gui_reading`]); on the newest step it follows what
//! comes next. `]e`/`[e` go to the next or previous error. A transcript
//! opened at a message lands on the step that wrote it, else on the last
//! error when the work is in trouble, else on the newest step.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dioxus_native::prelude::*;
use rho_agent_hosts::hosts::HostStatus;
use rho_agent_types::{Activity, AgentId, ChatSeq, MessageId, Rewind};
use rho_agents_client::address::{Scope, ScopeAddress as _};
use rho_agents_client::state::{UiBlock, UiToolStatus};
use rho_agents_client::steering::pressing;
use rho_agents_client::steps;
use rho_agents_client::work_name::transcript_heading;
use rho_gui_content::{Part, render_message};
use rho_gui_frame::{
    Behaviour, CardHere, Command, Frame, Heading, HostView, Keyed, Mode, ScreenProps, Target,
    use_frame, use_here, use_screen,
};
use rho_gui_reading::{Left, Reader, use_reader};

use crate::lines::{self, Captions, Kind, Step};
use crate::model::{Model, Reread};
use crate::naming::Names;
use crate::steer::{self, Ask, REWIND_AGENT_TO_HERE};
use crate::visualization::{self, Piece, Visualization};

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
    /// The steps in runs of [`RUN`], from the first: a run is drawn as
    /// one, and one whose steps did not move is the one drawn before.
    runs: Vec<Rc<[Step]>>,
    /// Some call still runs, so its time counts up.
    running: bool,
    /// The work is in trouble: it opens on its last error.
    trouble: bool,
    /// Every agent's log is read to its end, so the newest step and the
    /// last error are known: until then what shows is the copy.
    read: bool,
    /// Why there are no steps to show yet.
    waiting: Option<String>,
    /// Where a transcript opened at a message lands: the step, or `None`
    /// once the host has read the log again and it holds no such step.
    landing: Option<Option<usize>>,
    /// Whose host the pictures in what is said come from.
    lead: Option<AgentId>,
    /// The blocks the steps were read from, which say where a step went
    /// when a rewind takes blocks away.
    blocks: Vec<Arc<UiBlock>>,
}

/// The words the steps need from the directory and the mail.
struct Said<'a> {
    names: &'a Names<'a>,
    lead: rho_agent_types::AgentId,
    written: HashMap<(MessageId, Option<ChatSeq>), String>,
    /// Each agent named once a pass: a workset heads hundreds of steps
    /// with a handful of agents.
    agents: std::cell::RefCell<HashMap<rho_agent_types::AgentId, String>>,
}

impl Captions for Said<'_> {
    fn agent(&self, agent: rho_agent_types::AgentId) -> String {
        self.agents
            .borrow_mut()
            .entry(agent)
            .or_insert_with(|| self.names.work_name(agent).agent())
            .clone()
    }

    fn delivery(&self, message: MessageId) -> Option<String> {
        self.names.delivery(self.lead, message)
    }

    fn write(&self, message: MessageId, version: Option<ChatSeq>) -> Option<String> {
        self.written.get(&(message, version)).cloned()
    }
}

fn shown(
    model: Model,
    names: &Names,
    hosts: &[HostView],
    scope: Scope,
    now_ms: u64,
    read: &mut lines::Read,
    was: Option<&Shown>,
) -> Shown {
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
            runs: Vec::new(),
            running: false,
            trouble: false,
            read: false,
            waiting: Some(waiting.to_owned()),
            landing: None,
            lead: None,
            blocks: Vec::new(),
        };
    };
    let runtime = map.agent_spec(lead).map(|spec| spec.runtime_label());
    let heading = transcript_heading(
        &names.work_name(lead),
        matches!(scope, Scope::Agent(_)),
        runtime.as_deref(),
    );
    let runtimes = model.runtimes.read();
    let activity = members
        .iter()
        .filter_map(|agent| runtimes.get(*agent))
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
        agents: Default::default(),
    };
    let steps = read.steps(blocks, now_ms, &said);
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
            None if landing.reread == Reread::Read => Some(None),
            None => None,
        }
    });
    let waiting = match view {
        None => {
            Some(away(names, hosts, lead).unwrap_or_else(|| "loading the transcript…".to_owned()))
        }
        Some(_) if steps.is_empty() => Some("nothing has run yet".to_owned()),
        Some(_) => None,
    };
    Shown {
        title: heading.title,
        context: heading.context,
        marker,
        brief: names.brief(lead),
        runs: runs(&steps, was.map_or(&[], |was| &was.runs)),
        steps,
        running,
        trouble,
        read: agents.read_through(&scope),
        waiting,
        landing,
        lead: Some(lead),
        blocks: blocks.to_vec(),
    }
}

/// How many steps are drawn as one: a step that comes or changes draws its
/// run again, not every step.
const RUN: usize = 32;

/// `steps` in runs of [`RUN`], each the run drawn before (`was`) where it
/// holds the same steps.
fn runs(steps: &[Step], was: &[Rc<[Step]>]) -> Vec<Rc<[Step]>> {
    steps
        .chunks(RUN)
        .enumerate()
        .map(|(at, run)| match was.get(at) {
            Some(drawn) if **drawn == *run => drawn.clone(),
            _ => Rc::from(run),
        })
        .collect()
}

/// `lab away` while the work's host is not online.
fn away(names: &Names, hosts: &[HostView], lead: rho_agent_types::AgentId) -> Option<String> {
    let host = names.map.host_of_agent(lead)?;
    let view = hosts.iter().find(|view| view.id == host)?;
    (view.status != HostStatus::Online).then(|| format!("{} away", view.name))
}

/// The reader's region of a step: its block in the merged view, which
/// stays as steps come after it.
fn region(step: &Step) -> String {
    block_region(step.block)
}

fn block_region(block: usize) -> String {
    block.to_string()
}

fn region_block(key: &str) -> Option<usize> {
    key.parse().ok()
}

/// The step the point is in.
fn at_point(reader: Reader, steps: &[Step]) -> Option<usize> {
    let key = reader.point()?;
    steps.iter().position(|step| region(step) == key)
}

/// Puts the point at the start of a step.
fn go(reader: Reader, steps: &[Step], at: usize) {
    if let Some(step) = steps.get(at) {
        reader.to(region(step));
    }
}

/// Puts the point at the start of a step once it is laid out on the
/// page: a landing comes before the steps are, so it tries again for a
/// moment until the point is there.
fn land(frame: Frame, reader: Reader, steps: &[Step], at: usize, mut settled: Signal<bool>) {
    let Some(key) = steps.get(at).map(region) else {
        settled.set(true);
        return;
    };
    spawn(async move {
        for _ in 0..40 {
            reader.to(key.clone());
            let _ = frame
                .runtime()
                .spawn(async { tokio::time::sleep(Duration::from_millis(50)).await })
                .await;
            if reader.point().as_ref() == Some(&key) {
                break;
            }
        }
        settled.set(true);
    });
}

/// How many of a transcript's newest steps it opens with: more than a
/// window holds.
const FIRST_MOUNTED: usize = 24;

/// How many more steps each frame after the first mounts.
const MOUNT_CHUNK: usize = 64;

/// How many of the newest steps are in the page. A long transcript opens
/// with a window's worth and mounts the rest a chunk a frame after, so
/// opening it does not lay out every step at once (as rho-gui-chat's
/// thread does).
#[derive(Clone, Copy)]
struct Mounting {
    count: Signal<usize>,
    shown: Memo<Rc<Shown>>,
    reader: Reader,
}

impl Mounting {
    /// The steps in the page, as indices into all of them.
    fn first(&self) -> usize {
        self.shown.read().steps.len().saturating_sub((self.count)())
    }

    /// Mounts every step, and holds the reader's next act until the
    /// oldest, the last to mount, is laid out: for whatever goes among
    /// them all.
    fn all(&self) {
        let mut count = self.count;
        if *count.peek() == usize::MAX {
            return;
        }
        count.set(usize::MAX);
        if let Some(oldest) = self.shown.peek().steps.first() {
            self.reader.await_region(region(oldest));
        }
    }

    /// Mounts every step when `at` is not in the page yet.
    fn reach(&self, at: usize) {
        let len = self.shown.peek().steps.len();
        if at < len.saturating_sub(*self.count.peek()) {
            self.all();
        }
    }
}

#[allow(non_snake_case)]
pub fn TranscriptScreen(ScreenProps { address }: ScreenProps) -> Element {
    let frame = use_frame();
    let model = use_hook(|| {
        frame
            .published::<Model>()
            .expect("the agents model is published")
    });
    let scope = use_hook(|| Scope::from_address(&address));
    let Some(scope) = scope else {
        return rsx! { div { class: "gone", "nothing is at {address}" } };
    };
    use_effect(move || model.show(scope));
    use_drop(move || model.hide(scope));
    let mut tick = use_signal(|| 0u64);
    let here = use_here();
    // The steps of the blocks read before, so a transcript read again
    // reads only its new and changed blocks.
    let mut read = use_hook(|| CopyValue::new(lines::Read::default()));
    let mut last = use_hook(|| CopyValue::new(None::<Rc<Shown>>));
    let shown = use_memo(move || {
        // Out of view, it reads nothing, so nothing it would read wakes
        // it; it is read again when it comes back.
        if !here.shown()
            && let Some(last) = &*last.peek()
        {
            return last.clone();
        }
        let _ = tick();
        let map = model.map.read();
        let mail = crate::mailbox(frame);
        let mail = mail.as_ref().map(|mail| mail.read());
        let names = Names {
            map: &map,
            mail: mail.as_deref(),
        };
        let was = last.peek().clone();
        let shown = Rc::new(shown(
            model,
            &names,
            &frame.hosts(),
            scope,
            rho_agents_client::now_ms(),
            &mut read.write(),
            was.as_deref(),
        ));
        last.set(Some(shown.clone()));
        shown
    });
    let reader = use_reader(None);
    let bracket = use_signal(|| None::<char>);
    let mut landed = use_signal(|| false);
    // The newest step's region, while the point is on it: the point
    // follows what comes after.
    let mut newest = use_signal(|| None::<String>);
    let mounting = Mounting {
        count: use_signal(|| FIRST_MOUNTED),
        shown,
        reader,
    };
    // Whether the point has gone where the transcript opens: the rest
    // mounts after, so the landing is not held behind it.
    let settled = use_signal(|| false);
    use_effect(move || {
        if !settled() {
            return;
        }
        let len = shown.read().steps.len();
        let now = (mounting.count)();
        if now >= len {
            return;
        }
        // Made on the runtime: a tokio timer needs one to exist. It most
        // often fires after this frame is drawn.
        let frame_drawn = frame
            .runtime()
            .spawn(async { tokio::time::sleep(Duration::from_millis(1)).await });
        spawn(async move {
            let _ = frame_drawn.await;
            let mut count = mounting.count;
            if *count.peek() != now {
                return;
            }
            let next = now.saturating_add(MOUNT_CHUNK);
            let oldest = {
                let steps = &shown.peek().steps;
                steps.get(steps.len().saturating_sub(next)).map(region)
            };
            count.set(next);
            // The steps come in above the window: what it shows stays,
            // once the oldest of them is laid out.
            if let Some(oldest) = oldest {
                reader.await_region(oldest);
            }
            reader.hold();
        });
    });

    // A running call's time counts up while the screen is in view.
    let here = use_screen(move || {
        Behaviour::new()
            .keys(move |key, mode| {
                if mode != Mode::Normal {
                    return Keyed::Passed;
                }
                keys(frame, key, shown, reader, bracket, mounting)
            })
            .busy(move || reader.busy())
            .card(|| CardHere::Inspected)
            .commands(move || here_commands(frame, model, scope, shown, reader))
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

    // A rewind takes blocks away: the point stays on its step, wherever
    // that step now is, or goes to the nearest one before it that
    // survived.
    let mut before = use_hook(|| CopyValue::new(Vec::<Arc<UiBlock>>::new()));
    use_effect(move || {
        let shown = shown.read();
        let old = std::mem::replace(&mut *before.write(), shown.blocks.clone());
        let Some(at) = reader.point().and_then(|key| region_block(&key)) else {
            return;
        };
        let shows = |block: usize| shown.steps.iter().any(|step| step.block == block);
        if let Some(to) = lines::moved_point(&old, &shown.blocks, at, shows) {
            mounting.all();
            reader.to(block_region(to));
        }
    });

    // Hidden, the page is not laid out and loses its scroll; shown again,
    // it is as the reader left it. Before the landing, which a first
    // showing goes to instead.
    let mut hidden = use_hook(|| CopyValue::new(None::<Left>));
    use_effect(move || {
        if !here.shown() {
            if hidden.peek().is_none() {
                hidden.set(Some(reader.left()));
            }
        } else if let Some(left) = hidden.write().take() {
            reader.back(left);
        }
    });

    // Where it opens, once it has steps; a message it was opened at, as
    // soon as its step is read.
    use_effect(move || {
        let shown = shown.read();
        // Only a screen in view lays out the steps a landing goes to.
        if !here.shown() {
            return;
        }
        let steps = &shown.steps;
        match shown.landing {
            Some(Some(at)) => {
                model.landed(scope);
                landed.set(true);
                mounting.reach(at);
                land(frame, reader, steps, at, settled);
                return;
            }
            Some(None) => {
                model.landed(scope);
                frame.echo("this transcript does not record where the mail was sent");
            }
            None => {}
        }
        let Some(last) = steps.last().map(region) else {
            return;
        };
        if !*landed.peek() {
            // Until every log is read, what shows is the copy: where the
            // work ends is not known yet.
            if !shown.read {
                return;
            }
            landed.set(true);
            let error = shown
                .trouble
                .then(|| steps.iter().rposition(Step::is_error))
                .flatten();
            let at = error.unwrap_or(steps.len() - 1);
            mounting.reach(at);
            land(frame, reader, steps, at, settled);
        } else if newest.peek().as_ref() != Some(&last)
            && newest.peek().is_some()
            && reader.point() == *newest.peek()
        {
            reader.to(last.clone());
        }
        newest.set(Some(last));
    });

    let shown = shown.read().clone();
    let first = mounting.first();
    rsx! {
        style { {rho_gui_content::CSS} }
        div { class: "agents-page",
            Heading { title: shown.title.clone(),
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
                onmounted: move |event| reader.scroller(event.data()),
                onscroll: move |event: ScrollEvent| reader.scrolled(event.scroll_top()),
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
                    for (at, run) in shown.runs.iter().enumerate().skip(first / RUN) {
                        StepRun {
                            key: "{at}",
                            steps: Run(run.clone()),
                            from: if at == first / RUN { first % RUN } else { 0 },
                            before: (at * RUN).checked_sub(1).map(|before| shown.steps[before].kind.clone()),
                            reader: Reading(reader),
                            lead: shown.lead,
                        }
                    }
                }
            }
        }
    }
}

/// The reader, as a step's prop: one per screen, so every step's is the
/// same.
#[derive(Clone, Copy)]
struct Reading(Reader);

impl PartialEq for Reading {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A run of steps as a prop: the same run while it is the same `Rc`, as
/// [`runs`] keeps one whose steps did not move.
#[derive(Clone)]
struct Run(Rc<[Step]>);

impl PartialEq for Run {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// A run of steps, from `from` on; `before` is the step before the run.
#[component]
fn StepRun(
    steps: Run,
    from: usize,
    before: Option<Kind>,
    reader: Reading,
    lead: Option<AgentId>,
) -> Element {
    let steps = &steps.0;
    rsx! {
        for (at, step) in steps.iter().enumerate().skip(from) {
            StepView {
                key: "{step.block}",
                step: step.clone(),
                after: match at {
                    0 => before.clone(),
                    _ => Some(steps[at - 1].kind.clone()),
                },
                reader,
                lead,
            }
        }
    }
}

#[component]
fn StepView(step: Step, after: Option<Kind>, reader: Reading, lead: Option<AgentId>) -> Element {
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
        Kind::Status => "doing",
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
    let head = step.head.clone();
    let head_view = match &step.kind {
        Kind::Mail => {
            let (who, when) = match head.rsplit_once(" · ") {
                Some((who, when)) => (who.to_owned(), format!(" · {when}")),
                None => (head.to_string(), String::new()),
            };
            rsx! {
                span { class: "who", "{who}" }
                span { class: "when", "{when}" }
            }
        }
        Kind::Call { status, took, .. } => {
            let status_class = match status {
                UiToolStatus::Running => "state running",
                UiToolStatus::Success => "state ok",
                UiToolStatus::Error => "state error",
                UiToolStatus::Cancelled => "state cancelled",
                UiToolStatus::Reported | UiToolStatus::Ended => "state quiet",
            };
            let label = rho_agents_client::steps::tool_status_label(*status);
            rsx! {
                span { class: "ran", "{head}" }
                span { class: "sep", " · " }
                span { class: status_class, "{label}" }
                if !took.is_empty() {
                    span { class: "took", " {took}" }
                }
            }
        }
        _ => rsx! { "{head}" },
    };
    let key = region(&step);
    let body = step.body.words();
    rsx! {
        div { class,
            onmounted: move |event| reader.0.region(key.clone(), event.data()),
            if !step.head.is_empty() {
                div { class: "head", {head_view} }
            }
            if step.kind == Kind::Said {
                for piece in visualization::pieces(&body) {
                    match (piece, lead) {
                        (Piece::Visualization { id, rows }, Some(agent)) => rsx! {
                            Visualization { key: "{id}", agent, id, rows }
                        },
                        (Piece::Visualization { .. }, None) => rsx! {},
                        (Piece::Text(text), _) => rsx! { Words { text: text.to_owned() } },
                    }
                }
            } else if !body.is_empty() {
                div { class: "body",
                    // A line's wrapped rows start under its first word, as
                    // an editor's soft wrap keeps a line's indent.
                    for (index, line) in body.split('\n').enumerate() {
                        div { key: "{index}", class: "line", style: indent(line), "{line}" }
                    }
                }
            }
        }
    }
}

/// Hangs a body line's wrapped rows at its leading spaces: they pad the
/// line, and its first row starts that far back, where its spaces are.
fn indent(line: &str) -> String {
    let spaces = line.len() - line.trim_start_matches(' ').len();
    format!("padding-left: {spaces}ch; text-indent: -{spaces}ch;")
}

/// What the agent said, as Markdown the way a thread shows a message.
/// An `html` block stays code: a transcript runs nothing. Its own
/// component, so a step rendered again does not parse its words again.
#[component]
fn Words(text: String) -> Element {
    let parts = render_message(&text, &[]).parts;
    rsx! {
        for part in parts {
            match part {
                Part::Html(html) => rsx! { div { class: "words rho-message", dangerous_inner_html: html } },
                Part::Island(block) => rsx! {
                    div { class: "words rho-message",
                        pre { "```html\n{block.source}```" }
                    }
                },
            }
        }
    }
}

/// The screen's keys in `NOR`: `]e` and `[e` go between the errors, and
/// the reader takes the rest, as rho-gui's transcript buffer did.
fn keys(
    frame: Frame,
    key: &KeyboardData,
    shown: Memo<Rc<Shown>>,
    reader: Reader,
    mut bracket: Signal<Option<char>>,
    mounting: Mounting,
) -> Keyed {
    let typed = match key.key() {
        Key::Character(c) if !key.modifiers().ctrl() && !key.modifiers().alt() => Some(c),
        _ => None,
    };
    // A key that reaches across the whole transcript mounts all of it
    // first, so it never sees only the newest steps.
    if typed
        .as_deref()
        .is_some_and(|c| ["G", "g", "/", "?", "n", "N", "*"].contains(&c))
    {
        mounting.all();
    }
    if let Some(open) = bracket.take() {
        if typed.as_deref() == Some("e") {
            let steps = &shown.peek().steps;
            let from = at_point(reader, steps).unwrap_or(steps.len().saturating_sub(1));
            let back = open == '[';
            let errors = steps.iter().filter(|step| step.is_error()).count();
            match lines::seek(steps, from, back, Step::is_error) {
                Some(at) => {
                    mounting.reach(at);
                    go(reader, steps, at);
                }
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
        Some(open @ ("]" | "[")) => {
            bracket.set(open.chars().next());
            Keyed::Handled
        }
        _ => reader.key(key),
    }
}

/// `rewind agent to here`, on the step the point is in.
fn here_commands(
    frame: Frame,
    model: Model,
    scope: Scope,
    shown: Memo<Rc<Shown>>,
    reader: Reader,
) -> Vec<Command> {
    let shown = shown.peek();
    let Some(step) = at_point(reader, &shown.steps).and_then(|at| shown.steps.get(at)) else {
        return Vec::new();
    };
    let Some((agent, wpos)) = model.agents.peek().transcripts.told_at(&scope, step.block) else {
        return Vec::new();
    };
    let label = steer::label(frame, model, agent);
    vec![
        Command::new(&REWIND_AGENT_TO_HERE, move |frame, _, _| {
            let rewind: steer::Then = Rc::new(move |frame, agent| {
                steer::rewind(frame, model, agent, Rewind::After(wpos))
            });
            steer::choose(
                frame,
                model,
                &rho_chat::work::Target::One(agent),
                Ask::Agent,
                steer::reached(model, rewind),
            )
        })
        .target(Target::Here(label))
        .here(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(block: usize, text: &str) -> Step {
        Step {
            block,
            kind: Kind::Said,
            head: "".into(),
            body: lines::Body::Text(text.into()),
        }
    }

    /// A run whose steps did not move is the same run, so it is not drawn
    /// again; the run a step changed in, and a run that grew, are new.
    #[test]
    fn only_the_runs_that_moved_are_new() {
        let mut steps: Vec<Step> = (0..2 * RUN + 3).map(|at| said(at, "x")).collect();
        let first = runs(&steps, &[]);
        assert_eq!(first.len(), 3);
        steps[RUN + 1] = said(RUN + 1, "changed");
        steps.push(said(2 * RUN + 3, "new"));
        let again = runs(&steps, &first);
        assert!(Rc::ptr_eq(&first[0], &again[0]), "untouched");
        assert!(!Rc::ptr_eq(&first[1], &again[1]), "a step changed in it");
        assert!(!Rc::ptr_eq(&first[2], &again[2]), "it grew");
        assert_eq!(again[2].len(), 4);
        assert_eq!(again.concat(), steps);
    }
}
