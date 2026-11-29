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
//!
//! Only the steps near the view are in the page: they are drawn in runs,
//! and a [`ListWindow`] mounts the runs within a view and a half of it. A
//! key that reaches further, such as `G` or a search, finds its step in
//! the model and has its run mounted first ([`Listed`]).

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
use rho_agents_client::transcripts::BlockId;
use rho_agents_client::work_name::transcript_heading;
use rho_gui_content::{Part, render_message};
use rho_gui_frame::{
    Behaviour, CardHere, Command, Frame, Heading, HostView, Item, Items, Keyed, ListWindow, Mode,
    Newest, ScreenProps, Target, Windowed, use_frame, use_here, use_list_window, use_screen,
};
use rho_gui_reading::{Left, Listed, Reader, use_reader};

use crate::lines::{self, Captions, Kind, Step, Steps};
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

/// What the screen draws, read from the model, the directory and the
/// captions ([`Said`]).
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    /// `working · 2 errors`.
    marker: Option<(String, Tone)>,
    /// In runs, by their blocks: a run is drawn as one, and one whose
    /// steps did not change is the one drawn before.
    steps: Steps,
    /// Blocks are left to read: the steps are the newest and those read
    /// before, and the next pass reads more.
    partial: bool,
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
}

/// What the heading and the sheet say of the work, read from the
/// directory and the mail: it moves with them, not with the steps.
#[derive(Clone, Debug, PartialEq)]
struct Titled {
    title: String,
    context: Vec<String>,
    brief: Option<String>,
}

fn titled(names: &Names, scope: Scope) -> Titled {
    let Some((lead, _)) = names.map.scope_agents(scope) else {
        return Titled {
            title: "transcript".to_owned(),
            context: Vec::new(),
            brief: None,
        };
    };
    let runtime = names.map.agent_spec(lead).map(|spec| spec.runtime_label());
    let heading = transcript_heading(
        &names.work_name(lead),
        matches!(scope, Scope::Agent(_)),
        runtime.as_deref(),
    );
    Titled {
        title: heading.title,
        context: heading.context,
        brief: names.brief(lead),
    }
}

/// What the blocks name from the directory and the mail: the agents
/// they head steps with, and the messages handed over or written.
#[derive(Debug, Default, PartialEq)]
struct Named {
    agents: HashSet<AgentId>,
    delivered: HashSet<MessageId>,
    writes: HashSet<(MessageId, Option<ChatSeq>)>,
}

fn named(blocks: &[Arc<UiBlock>]) -> Named {
    let mut named = Named::default();
    for block in blocks {
        match &**block {
            UiBlock::AgentHeading { agent } => {
                named.agents.insert(*agent);
            }
            UiBlock::MessageDraft { from, .. } => {
                named.agents.insert(*from);
            }
            UiBlock::Delivered { message, .. } => {
                named.delivered.insert(*message);
            }
            UiBlock::MailWritten { message, version } => {
                named.writes.insert((*message, *version));
            }
            _ => {}
        }
    }
    named
}

/// The words the steps read from the directory and the mail, for what
/// the blocks name ([`Named`]): mail that changes none of them reads no
/// step again.
#[derive(Debug, Default, PartialEq)]
struct Said {
    agents: HashMap<AgentId, String>,
    delivered: HashMap<MessageId, String>,
    written: HashMap<(MessageId, Option<ChatSeq>), String>,
}

fn said(names: &Names, scope: Scope, named: &Named) -> Said {
    let Some((lead, _)) = names.map.scope_agents(scope) else {
        return Said::default();
    };
    let written = match (names.mail, names.endpoint(lead)) {
        (Some(mail), Some(endpoint)) if !named.writes.is_empty() => mail
            .written_mail(endpoint, &named.writes)
            .into_iter()
            .map(|(key, written)| (key, written.caption()))
            .collect(),
        _ => HashMap::new(),
    };
    Said {
        agents: named
            .agents
            .iter()
            .map(|agent| (*agent, names.work_name(*agent).agent()))
            .collect(),
        delivered: named
            .delivered
            .iter()
            .filter_map(|message| Some((*message, names.delivery(lead, *message)?)))
            .collect(),
        written,
    }
}

impl Captions for Said {
    fn agent(&self, agent: AgentId) -> String {
        self.agents
            .get(&agent)
            .expect("the captions name every agent the blocks do")
            .clone()
    }

    fn delivery(&self, message: MessageId) -> Option<String> {
        self.delivered.get(&message).cloned()
    }

    fn write(&self, message: MessageId, version: Option<ChatSeq>) -> Option<String> {
        self.written.get(&(message, version)).cloned()
    }
}

#[allow(clippy::too_many_arguments)]
fn shown(
    model: Model,
    names: &Names,
    hosts: &[HostView],
    scope: Scope,
    now_ms: u64,
    read: &mut lines::Read,
    said: &Said,
    captioned: u64,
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
            marker: None,
            steps: Steps::default(),
            partial: false,
            running: false,
            trouble: false,
            read: false,
            waiting: Some(waiting.to_owned()),
            landing: None,
            lead: None,
        };
    };
    let runtimes = model.runtimes.read();
    let activity = members
        .iter()
        .filter_map(|agent| runtimes.get(*agent))
        .map(|heard| heard.state.activity())
        .min_by_key(|activity| pressing(*activity));
    let view = agents.view(&scope);
    let (blocks, ids): (&[Arc<UiBlock>], &[BlockId]) = view
        .as_ref()
        .map_or((&[], &[]), |view| (&view.state.blocks, view.ids));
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
    let (steps, partial) = read.steps(blocks, ids, now_ms, said, captioned, READ_FOR);
    let running = steps.iter().any(|step| {
        matches!(
            step.kind,
            Kind::Call {
                status: UiToolStatus::Running,
                ..
            }
        )
    });
    // A mail's step may be among those not read yet.
    let landing = (!partial)
        .then(|| model.landing(scope))
        .flatten()
        .and_then(|landing| {
            let mail = names.mail?.chat(landing.endpoint)?.message(landing.mail)?;
            match steps::mail_block(blocks, mail) {
                Some(block) => Some(lines::at_block(&steps, ids, block)),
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
        marker,
        partial,
        steps,
        running,
        trouble,
        read: agents.read_through(&scope),
        waiting,
        landing,
        lead: Some(lead),
    }
}

/// What `read` reads while the screen is `shown`; out of view, what it
/// read `last`, so nothing it would read wakes it. It is read again when
/// the screen comes back.
fn in_view<T: Clone + 'static>(
    shown: bool,
    mut last: CopyValue<Option<T>>,
    read: impl FnOnce() -> T,
) -> T {
    if !shown && let Some(last) = &*last.peek() {
        return last.clone();
    }
    let value = read();
    last.set(Some(value.clone()));
    value
}

/// How long a pass reads blocks it has not read before; the rest wait for
/// the next.
const READ_FOR: Duration = Duration::from_micros(500);

/// A row's height: the frame's `--row`.
const ROW: f64 = 24.0;

/// `lab away` while the work's host is not online.
fn away(names: &Names, hosts: &[HostView], lead: rho_agent_types::AgentId) -> Option<String> {
    let host = names.map.host_of_agent(lead)?;
    let view = hosts.iter().find(|view| view.id == host)?;
    (view.status != HostStatus::Online).then(|| format!("{} away", view.name))
}

/// The reader's region of a step: which block of the merged view it is,
/// which stays as blocks merge in around it ([`BlockId`]), and which part
/// of the block's it is after the first.
fn region(step: &Step) -> String {
    match step.part {
        0 => block_region(step.id),
        part => format!("{}.{part}", block_region(step.id)),
    }
}

/// An agent's block as `<agent>:<at>`, the heading over it as
/// `<agent>^<at>`.
fn block_region(id: BlockId) -> String {
    match id {
        BlockId::Said { agent, at } => format!("{}:{at}", agent.encoded()),
        BlockId::Heading { agent, at } => format!("{}^{at}", agent.encoded()),
    }
}

fn region_block(key: &str) -> Option<BlockId> {
    region_part(key).map(|(id, _)| id)
}

fn region_part(key: &str) -> Option<(BlockId, usize)> {
    let (block, part) = match key.split_once('.') {
        Some((block, part)) => (block, part.parse().ok()?),
        None => (key, 0),
    };
    let id = match block.split_once(':') {
        Some((agent, at)) => BlockId::Said {
            agent: AgentId::from_encoded(agent).ok()?,
            at: at.parse().ok()?,
        },
        None => {
            let (agent, at) = block.split_once('^')?;
            BlockId::Heading {
                agent: AgentId::from_encoded(agent).ok()?,
                at: at.parse().ok()?,
            }
        }
    };
    Some((id, part))
}

/// The step the point is in.
fn at_point(reader: Reader, steps: &Steps) -> Option<usize> {
    let (block, part) = region_part(&reader.point()?)?;
    steps.of_part(block, part)
}

/// Puts the point at the start of a step.
fn go(reader: Reader, steps: &Steps, at: usize) {
    if let Some(step) = steps.get(at) {
        reader.to(region(step));
    }
}

/// Puts the point at the start of a step once it is laid out on the
/// page: a landing comes before the steps are, so it tries again for a
/// moment until the point is there. Steps read after it, older ones, come
/// above it and move it down the page, out of the view: until every block
/// is read, it goes there again, unless the point has left it.
fn land(frame: Frame, reader: Reader, shown: Memo<Rc<Shown>>, at: usize) {
    let Some(key) = shown.peek().steps.get(at).map(region) else {
        return;
    };
    spawn(async move {
        let mut there = false;
        let mut tries = 0;
        while tries < 40 {
            reader.to(key.clone());
            let _ = frame
                .runtime()
                .spawn(async { tokio::time::sleep(Duration::from_millis(50)).await })
                .await;
            let on = reader.point().as_ref() == Some(&key);
            if there && !on {
                break;
            }
            there |= on;
            if !shown.peek().partial {
                if on {
                    break;
                }
                tries += 1;
            }
        }
    });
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
    // What the blocks name, and the words the directory and the mail have
    // for it: mail that changes none of them reads no step again. Like
    // the steps, they are not read out of view.
    let named_last = use_hook(|| CopyValue::new(None));
    let named = use_memo(move || {
        in_view(here.shown(), named_last, || {
            let agents = model.agents.read();
            let blocks = agents
                .view(&scope)
                .map_or(&[][..], |view| &view.state.blocks[..]);
            Rc::new(named(blocks))
        })
    });
    let said_last = use_hook(|| CopyValue::new(None));
    let said = use_memo(move || {
        in_view(here.shown(), said_last, || {
            let map = model.map.read();
            let mail = crate::mailbox(frame);
            let mail = mail.as_ref().map(|mail| mail.read());
            let names = Names {
                map: &map,
                mail: mail.as_deref(),
            };
            Rc::new(said(&names, scope, &named.read()))
        })
    });
    let titled_last = use_hook(|| CopyValue::new(None));
    let titled = use_memo(move || {
        in_view(here.shown(), titled_last, || {
            let map = model.map.read();
            let mail = crate::mailbox(frame);
            let mail = mail.as_ref().map(|mail| mail.read());
            let names = Names {
                map: &map,
                mail: mail.as_deref(),
            };
            titled(&names, scope)
        })
    });
    // The captions the steps were read with, and how many times they
    // changed: the steps captioned from them are read again then.
    let mut captioned = use_hook(|| CopyValue::new((None::<Rc<Said>>, 0u64)));
    let shown_last = use_hook(|| CopyValue::new(None));
    let shown = use_memo(move || {
        in_view(here.shown(), shown_last, || {
            let _ = tick();
            // The blocks' names first: a said read before them would be for
            // the blocks before.
            let _ = named.read();
            let said = said();
            let captions = {
                let mut captioned = captioned.write();
                if !captioned
                    .0
                    .as_ref()
                    .is_some_and(|was| Rc::ptr_eq(was, &said))
                {
                    *captioned = (Some(said.clone()), captioned.1 + 1);
                }
                captioned.1
            };
            let map = model.map.read();
            // Only a landing reads the mail, and the message it lands on is
            // there before it opens.
            let mail = crate::mailbox(frame);
            let mail = mail.as_ref().map(|mail| mail.peek());
            let names = Names {
                map: &map,
                mail: mail.as_deref(),
            };
            Rc::new(shown(
                model,
                &names,
                &frame.hosts(),
                scope,
                rho_agents_client::now_ms(),
                &mut read.write(),
                &said,
                captions,
            ))
        })
    });
    let reader = use_reader(None);
    let bracket = use_signal(|| None::<char>);
    let mut landed = use_signal(|| false);
    // The newest step's region, while the point is on it: the point
    // follows what comes after.
    let mut newest = use_signal(|| None::<String>);
    // A move to the newest step is waiting for the frame to be drawn.
    let mut follow_queued = use_hook(|| CopyValue::new(false));
    // Only the pieces near the view are in the page; the reader reaches
    // the rest through the model.
    // A run drawn as before has the items it had, by its drawing.
    let mut run_items = use_hook(|| CopyValue::new(HashMap::<u64, Rc<[Item]>>::new()));
    let pieces = use_memo(move || {
        let shown = shown.read();
        let steps = &shown.steps;
        let was = std::mem::take(&mut *run_items.write());
        let mut now = HashMap::with_capacity(steps.runs().len());
        let mut items = Vec::with_capacity(steps.pieces().len());
        for pieces in steps.pieces().chunk_by(|a, b| a.run == b.run) {
            let run = &steps.runs()[pieces[0].run];
            let of_run = was.get(&run.drawn()).cloned().unwrap_or_else(|| {
                pieces
                    .iter()
                    .map(|piece| Item {
                        key: region(&run.steps[piece.steps.start]).into(),
                        estimate: piece.rows as f64 * ROW,
                    })
                    .collect()
            });
            items.extend(of_run.iter().cloned());
            now.insert(run.drawn(), of_run);
        }
        run_items.set(now);
        Items::from([Rc::<[Item]>::from(items)])
    });
    let window = use_list_window(pieces, Newest::Bottom);
    use_hook(|| reader.list(Rc::new(Listing { shown, window })));

    // Blocks are left to read: the next pass reads more, after this one is
    // drawn.
    use_effect(move || {
        if !shown.read().partial {
            return;
        }
        let frame_drawn = frame
            .runtime()
            .spawn(async { tokio::time::sleep(Duration::from_millis(1)).await });
        spawn(async move {
            let _ = frame_drawn.await;
            tick += 1;
        });
    });

    // A running call's time counts up while the screen is in view.
    let here = use_screen(move || {
        Behaviour::new()
            .keys(move |key, mode| {
                if mode != Mode::Normal {
                    return Keyed::Passed;
                }
                keys(frame, key, shown, reader, bracket)
            })
            .busy(move || reader.busy())
            .card(|| CardHere::Inspected)
            .commands(move || here_commands(frame, model, shown, reader))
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
    let mut before = use_hook(|| CopyValue::new(Steps::default()));
    use_effect(move || {
        let shown = shown.read();
        let old = std::mem::replace(&mut *before.write(), shown.steps.clone());
        let Some(at) = reader.point().and_then(|key| region_block(&key)) else {
            return;
        };
        if let Some(to) = lines::moved_point(&old, &shown.steps, at) {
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
        let memo = shown;
        let shown = memo.read();
        // Only a screen in view lays out the steps a landing goes to.
        if !here.shown() {
            return;
        }
        let steps = &shown.steps;
        match shown.landing {
            Some(Some(at)) => {
                model.landed(scope);
                landed.set(true);
                land(frame, reader, memo, at);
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
            // work ends is not known yet. Its last error may be among the
            // blocks still to read.
            if !shown.read || (shown.trouble && shown.partial) {
                return;
            }
            landed.set(true);
            let error = shown
                .trouble
                .then(|| {
                    let back = steps.iter().rev().position(Step::is_error)?;
                    Some(steps.len() - 1 - back)
                })
                .flatten();
            let at = error.unwrap_or(steps.len() - 1);
            land(frame, reader, memo, at);
        } else if !*follow_queued.peek()
            && newest.peek().is_some()
            && newest.peek().as_ref() != Some(&last)
            && reader.point() == *newest.peek()
        {
            // Once a frame, to the newest step then: steps can come
            // faster than frames, and each move reads the page. A move
            // already waiting goes to the newest when it goes.
            follow_queued.set(true);
            let frame_drawn = frame
                .runtime()
                .spawn(async { tokio::time::sleep(Duration::from_millis(1)).await });
            spawn(async move {
                let _ = frame_drawn.await;
                follow_queued.set(false);
                if let Some(newest) = newest.peek().clone() {
                    reader.to(newest);
                }
            });
        }
        newest.set(Some(last));
    });

    let steps = shown;
    let shown = shown.read().clone();
    rsx! {
        style { {rho_gui_content::CSS} }
        div { class: "agents-page",
            Heading { title: titled.read().title.clone(),
                for words in titled.read().context.iter() {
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
                onscroll: move |event: ScrollEvent| {
                    window.scrolled(event.scroll_top());
                    reader.scrolled(event.scroll_top());
                },
                onresize: move |event: Event<ResizeData>| {
                    if let Ok(size) = event.get_content_box_size() {
                        window.viewed(size.height);
                    }
                },
                div { class: "agents-column",
                    if let Some(brief) = &titled.read().brief {
                        div { class: "agents-brief",
                            div { class: "label", "brief" }
                            div { class: "text", "{brief}" }
                        }
                    }
                    if let Some(words) = &shown.waiting {
                        div { class: "agents-quiet", "{words}" }
                    }
                    Windowed {
                        window,
                        item: move |at: usize| {
                            let shown = steps.read();
                            let piece = &shown.steps.pieces()[at];
                            rsx! {
                                StepRun {
                                    steps: Run(shown.steps.runs()[piece.run].steps.clone()),
                                    from: piece.steps.start,
                                    to: piece.steps.end,
                                    before: shown
                                        .steps
                                        .piece_start(piece)
                                        .checked_sub(1)
                                        .map(|before| shown.steps[before].kind.clone()),
                                    reader: Reading(reader),
                                    lead: shown.lead,
                                }
                            }
                        },
                        // A piece drawn taller or shorter than it was thought
                        // to be, above the view, leaves the view on what it
                        // showed; the point is drawn on its text as it is.
                        resized: move |_| {
                            reader.redraw();
                            reader.hold();
                        },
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

/// Every step, for the reader: those in runs the window has not
/// mounted are reached through it.
struct Listing {
    shown: Memo<Rc<Shown>>,
    window: ListWindow,
}

impl Listed for Listing {
    fn len(&self) -> usize {
        self.shown.peek().steps.len()
    }

    fn key(&self, index: usize) -> String {
        region(&self.shown.peek().steps[index])
    }

    fn index(&self, key: &str) -> Option<usize> {
        let (block, part) = region_part(key)?;
        self.shown.peek().steps.of_part(block, part)
    }

    fn text(&self, index: usize) -> String {
        let shown = self.shown.peek();
        let step = &shown.steps[index];
        match step.head.is_empty() {
            true => step.body.words().into_owned(),
            false => format!("{}\n{}", step.head, step.body.words()),
        }
    }

    fn stamp(&self, index: usize) -> u64 {
        self.shown
            .peek()
            .steps
            .stamp(index)
            .expect("a step within the transcript")
    }

    fn mount(&self, index: usize) -> Option<f64> {
        self.window.around(self.shown.peek().steps.piece_of(index)?)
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

/// The steps of a run `from` up to `to`; `before` is the step before
/// them.
#[component]
fn StepRun(
    steps: Run,
    from: usize,
    to: usize,
    before: Option<Kind>,
    reader: Reading,
    lead: Option<AgentId>,
) -> Element {
    let steps = &steps.0;
    rsx! {
        for (at, step) in steps.iter().enumerate().take(to).skip(from) {
            StepView {
                key: "{region(step)}",
                step: step.clone(),
                after: match at {
                    at if at == from => before.clone(),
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
) -> Keyed {
    let typed = match key.key() {
        Key::Character(c) if !key.modifiers().ctrl() && !key.modifiers().alt() => Some(c),
        _ => None,
    };
    if let Some(open) = bracket.take() {
        if typed.as_deref() == Some("e") {
            let steps = &shown.peek().steps;
            let from = at_point(reader, steps).unwrap_or(steps.len().saturating_sub(1));
            let back = open == '[';
            let errors = steps.iter().filter(|step| step.is_error()).count();
            match lines::seek(steps, from, back, Step::is_error) {
                Some(at) => go(reader, steps, at),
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
    shown: Memo<Rc<Shown>>,
    reader: Reader,
) -> Vec<Command> {
    let shown = shown.peek();
    let Some(step) = at_point(reader, &shown.steps).and_then(|at| shown.steps.get(at)) else {
        return Vec::new();
    };
    let Some((agent, wpos)) = model.agents.peek().transcripts.told(step.id) else {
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
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::sync::Arc;

    use rho_agent_types::{AgentId, AgentIdDomain, ChatSeq, MessageId};
    use rho_agents_client::state::UiBlock;

    use super::named;
    use crate::lines::{self, Captions};

    /// Answers every caption, noting what it was asked for.
    #[derive(Default)]
    struct Asked {
        agents: RefCell<HashSet<AgentId>>,
        delivered: RefCell<HashSet<MessageId>>,
        writes: RefCell<HashSet<(MessageId, Option<ChatSeq>)>>,
    }

    impl Captions for Asked {
        fn agent(&self, agent: AgentId) -> String {
            self.agents.borrow_mut().insert(agent);
            "an agent".to_owned()
        }
        fn delivery(&self, message: MessageId) -> Option<String> {
            self.delivered.borrow_mut().insert(message);
            None
        }
        fn write(&self, message: MessageId, version: Option<ChatSeq>) -> Option<String> {
            self.writes.borrow_mut().insert((message, version));
            None
        }
    }

    /// The captions are read for what the blocks name alone, so the
    /// blocks name every agent and message the steps ask a caption of.
    #[test]
    fn the_blocks_name_all_the_steps_caption() {
        let agent = |n| AgentId::from_counter(n, &AgentIdDomain(0)).unwrap();
        let message = |n| MessageId(ChatSeq(n));
        let blocks = [
            UiBlock::AgentHeading { agent: agent(1) },
            UiBlock::MessageDraft {
                from: agent(2),
                text: "drafting".to_owned(),
            },
            UiBlock::Delivered {
                message: message(3),
                text: "handed over".to_owned(),
            },
            UiBlock::MailWritten {
                message: message(4),
                version: Some(ChatSeq(5)),
            },
            UiBlock::UserMessage {
                text: "names nothing".to_owned(),
            },
        ]
        .map(Arc::new);
        let asked = Asked::default();
        lines::steps(&blocks, 0, &asked);
        let named = named(&blocks);
        assert_eq!(*asked.agents.borrow(), named.agents);
        assert_eq!(*asked.delivered.borrow(), named.delivered);
        assert_eq!(*asked.writes.borrow(), named.writes);
        assert_eq!(named.agents.len(), 2);
    }
}
