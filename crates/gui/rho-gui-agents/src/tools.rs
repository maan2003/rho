//! A workset's terminals and desktops, opened from wherever the workset
//! is in view (`agents.Work beside an agent`): each slides in as a pane
//! beside the thread the workset started from. The screens are
//! rho-gui-raw's, at `agent:<id>/term/<n>` and `agent:<id>/desktop/<name>`;
//! this only says which one. A tool is the workset's, whichever of its
//! agents started it.

use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_agent_types::AgentId;
use rho_agents_client::address::AgentAddress;
use rho_agents_client::map::AgentMap;
use rho_agents_client::work_name::tool_title;
use rho_chat::work::Target as Works;
use rho_dealer::Addressed as _;
use rho_desktop_client::stream::Desktops;
use rho_gui_frame::{Answer, Command, Frame, Prompt, Spelling, Target};
use rho_terminal::channel::TerminalPick;
use rho_terminal::stream::Terminals;

use crate::model::Model;
use crate::steer::{self, Ask, Then};

pub static OPEN_TERMINAL: Spelling = Spelling {
    name: "open terminal",
    aliases: &[("terminal", 9), ("term", 8), ("console", 5)],
    argument: None,
};

pub static NEW_TERMINAL: Spelling = Spelling {
    name: "new terminal",
    aliases: &[("another terminal", 8), ("start terminal", 7)],
    argument: None,
};

pub static OPEN_DESKTOP: Spelling = Spelling {
    name: "open desktop",
    aliases: &[("desktop", 9), ("screen", 6), ("browser window", 4)],
    argument: None,
};

/// `open terminal`, `new terminal` and `open desktop`, on the workset in
/// context.
pub fn commands(frame: Frame, model: Model) -> Vec<Command> {
    let here = steer::here(frame, model);
    let (work, row) = steer::with_names(frame, model, |names| {
        let work = names.work();
        let work = on_threads(
            &here.work,
            || work.every_workset(),
            |lead| work.workset_thread(lead).is_some(),
        );
        let row = match &work {
            Works::One(lead) => Target::Here(names.work_name(*lead).work()),
            Works::Sealed => Target::Shown(steer::LOCAL_THREAD.to_owned()),
            Works::Among(leads) if leads.is_empty() => Target::Here("no workset".to_owned()),
            Works::Among(_) | Works::Anything => Target::Pick("workset"),
        };
        (Rc::new(work), row)
    });
    let command = |spelling: &'static Spelling, then: Then| {
        let work = work.clone();
        Command::new(spelling, move |frame, _, _| {
            steer::choose(frame, model, &work, Ask::Workset, then.clone())
        })
        .target(row.clone())
    };
    vec![
        command(
            &OPEN_TERMINAL,
            steer::reached(
                model,
                Rc::new(move |frame, agent| terminal(frame, model, agent, false)),
            ),
        ),
        command(
            &NEW_TERMINAL,
            steer::reached(
                model,
                Rc::new(move |frame, agent| terminal(frame, model, agent, true)),
            ),
        ),
        command(
            &OPEN_DESKTOP,
            Rc::new(move |frame, agent| desktop(frame, model, agent)),
        ),
    ]
}

/// Of the worksets `work` means, those whose tools have a thread to slide
/// in beside (`has_thread`): a tool opens only there. A workset here with
/// none is not offered, nor taken without asking; then every workset
/// with one is asked among, and none leaves the list empty.
fn on_threads(
    work: &Works,
    every: impl FnOnce() -> Vec<AgentId>,
    has_thread: impl Fn(AgentId) -> bool,
) -> Works {
    match work {
        Works::Sealed => Works::Sealed,
        Works::One(lead) if has_thread(*lead) => Works::One(*lead),
        Works::Among(leads) => {
            match Works::of(
                leads
                    .iter()
                    .copied()
                    .filter(|lead| has_thread(*lead))
                    .collect(),
            ) {
                Works::Anything => Works::Among(Vec::new()),
                kept => kept,
            }
        }
        Works::One(_) | Works::Anything => Works::Among(
            every()
                .into_iter()
                .filter(|lead| has_thread(*lead))
                .collect(),
        ),
    }
}

/// The agent the host says runs a tool, when it is of `agent`'s workset.
fn workset_owner(map: &AgentMap, agent: AgentId, encoded: &str) -> Option<AgentId> {
    let owner = AgentId::from_encoded(encoded).ok()?;
    let same = map.host_of_agent(owner)? == map.host_of_agent(agent)?
        && map.agent_workset(owner)? == map.agent_workset(agent)?;
    same.then_some(owner)
}

/// Opens a terminal of the agent's workset: with `new` a fresh one under
/// the agent; else the one that runs, asking which when several do, and
/// starting one when none does. What runs is what the host last said.
fn terminal(frame: Frame, model: Model, agent: AgentId, new: bool) {
    let in_workset = {
        let map = model.map.peek();
        let published = frame.published::<Signal<Terminals>>();
        let terminals = published.as_ref().map(|terminals| terminals.peek());
        match (map.host_of_agent(agent), terminals.as_deref()) {
            (Some(host), Some(terminals)) => terminals
                .of_host(host)
                .unwrap_or_default()
                .iter()
                .filter_map(|info| Some((workset_owner(&map, agent, &info.agent)?, info.clone())))
                .collect(),
            _ => Vec::new(),
        }
    };
    match rho_terminal::channel::pick_terminal(agent, in_workset, new) {
        TerminalPick::Start(terminal) => {
            open(frame, model, AgentAddress::terminal(agent, terminal))
        }
        TerminalPick::Open(owner, terminal) => {
            open(frame, model, AgentAddress::terminal(owner, terminal))
        }
        TerminalPick::Ask(running) => {
            let tools = running
                .into_iter()
                .map(|(owner, info)| (AgentAddress::terminal(owner, info.terminal_id), info.title))
                .collect();
            ask(frame, model, "terminal:", tools);
        }
    }
}

/// Opens the workset's one desktop, or asks which of its desktops.
fn desktop(frame: Frame, model: Model, agent: AgentId) {
    let desktops: Vec<(AgentAddress, String)> = {
        let map = model.map.peek();
        let published = frame.published::<Signal<Desktops>>();
        let desktops = published.as_ref().map(|desktops| desktops.peek());
        match (map.host_of_agent(agent), desktops.as_deref()) {
            (Some(host), Some(desktops)) => desktops
                .of_host(host)
                .unwrap_or_default()
                .iter()
                .filter_map(|session| {
                    let owner = workset_owner(&map, agent, &session.agent)?;
                    AgentAddress::desktop(owner, session.name.clone())
                })
                .map(|at| (at, "desktop".to_owned()))
                .collect(),
            _ => Vec::new(),
        }
    };
    match desktops.as_slice() {
        [] => frame.echo("the workset runs no desktop"),
        [(desktop, _)] => open(frame, model, desktop.clone()),
        _ => ask(frame, model, "desktop:", desktops),
    }
}

/// Slides onto `tool` beside the thread its workset started from, where
/// it stays attached (`agents.Terminal`): never a place of its own.
fn open(frame: Frame, model: Model, tool: AgentAddress) {
    let thread = steer::with_names(frame, model, |names| {
        names.work().workset_thread(tool.agent)
    });
    match thread {
        Some(thread) => frame.open_pane(thread.address(), tool.address()),
        None => frame.echo(format!("{}: its workset is on no thread", tool.part)),
    }
}

/// Asks which of several running tools to open: each by its title, with
/// a word on what it shows.
fn ask(frame: Frame, model: Model, question: &'static str, tools: Vec<(AgentAddress, String)>) {
    let answers: Rc<Vec<Answer>> = Rc::new(steer::with_names(frame, model, |names| {
        tools
            .iter()
            .enumerate()
            .map(|(index, (at, word))| Answer {
                keys: String::new(),
                text: tool_title(&names.work_name(at.agent).work(), &at.part),
                word: word.clone(),
                key: index.to_string(),
                ..Default::default()
            })
            .collect()
    }));
    let offered = answers.clone();
    frame.ask(Prompt::new(
        question,
        move |line| {
            let needle = line.trim().to_lowercase();
            offered
                .iter()
                .filter(|answer| {
                    answer.text.to_lowercase().contains(&needle)
                        || answer.word.to_lowercase().contains(&needle)
                })
                .cloned()
                .collect()
        },
        move |frame, line, answer| {
            let chosen = answer
                .and_then(|answer| answer.key.parse::<usize>().ok())
                .and_then(|index| tools.get(index));
            match chosen {
                Some((at, _)) => open(frame, model, at.clone()),
                None => frame.echo(format!("{question} none called {:?}", line.trim())),
            }
        },
    ));
}

#[cfg(test)]
mod tests {
    use rho_agent_types::AgentIdDomain;

    use super::*;

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &AgentIdDomain(3)).unwrap()
    }

    /// A workset whose tools have no thread to open beside is never taken
    /// or offered: the one here without a thread gives way to asking among
    /// those with one, a thread's several narrow to the ones with a
    /// thread, and with none the list is empty rather than everything.
    #[test]
    fn only_worksets_on_a_thread_are_offered() {
        let (threaded, speaker, other) = (agent(1), agent(2), agent(3));
        let every = || vec![speaker, threaded, other];
        let has = |lead| lead != speaker;
        assert_eq!(
            on_threads(&Works::One(threaded), every, has),
            Works::One(threaded)
        );
        assert_eq!(
            on_threads(&Works::One(speaker), every, has),
            Works::Among(vec![threaded, other]),
            "the speaker's workset is not the default"
        );
        assert_eq!(
            on_threads(&Works::Anything, every, has),
            Works::Among(vec![threaded, other])
        );
        assert_eq!(
            on_threads(&Works::Among(vec![speaker, other]), every, has),
            Works::One(other),
            "of the thread's own, the one with a thread"
        );
        assert_eq!(
            on_threads(&Works::Among(vec![speaker]), every, has),
            Works::Among(Vec::new())
        );
        assert_eq!(
            on_threads(&Works::Anything, every, |_| false),
            Works::Among(Vec::new())
        );
        assert_eq!(on_threads(&Works::Sealed, every, has), Works::Sealed);
    }
}
