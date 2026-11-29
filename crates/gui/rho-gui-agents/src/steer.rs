//! The commands about agents and their work (`agents.Agent`, `flow Steer
//! an agent`): each acts on the agent or workset the screen in view is
//! about ([`rho_chat::work::Here`]), shown on its row, and asks which with
//! a prompt otherwise. Words typed after a steering command's name name
//! another agent: `:stop agent clock`.

use std::future::Future;
use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_agent_types::{AgentId, Rewind};
use rho_agents_client::address::{Scope, ScopeAddress as _};
use rho_agents_client::protocol::worksets::{Cancel, CancelResult, Eval, RewindAgent, StopAgent};
use rho_agents_client::snippets;
use rho_agents_client::steering::{self, NOT_ATTACHED};
use rho_agents_client::work_name::distinct;
use rho_chat::work::Target;
use rho_dealer::Addressed as _;
use rho_gui_frame::{Answer, Command, Frame, Prompt, Spelling};

use crate::model::Model;
use crate::naming::Names;

pub static REWIND_AGENT: Spelling = Spelling {
    name: "rewind agent",
    aliases: &[
        ("rewind", 9),
        ("rewind turns", 9),
        ("undo turn", 7),
        ("rollback", 6),
        ("go back", 4),
    ],
    argument: Some("turns"),
};

pub static REWIND_AGENT_TO_HERE: Spelling = Spelling {
    name: "rewind agent to here",
    aliases: &[
        ("rewind to here", 9),
        ("rewind here", 8),
        ("rewind to step", 7),
    ],
    argument: None,
};

pub static COMPACT_AGENT: Spelling = Spelling {
    name: "compact agent",
    aliases: &[
        ("compact context", 9),
        ("shrink context", 7),
        ("summarize context", 6),
        ("context", 4),
    ],
    argument: Some("agent"),
};

pub static RESET_AGENT_CACHE: Spelling = Spelling {
    name: "reset agent cache",
    aliases: &[("new cache key", 9), ("clear cache", 8), ("cache", 6)],
    argument: Some("agent"),
};

pub static SET_AGENT_RUNTIME: Spelling = Spelling {
    name: "set agent runtime",
    aliases: &[
        ("model", 8),
        ("switch model", 9),
        ("change model", 9),
        ("runtime", 8),
        ("effort", 6),
    ],
    argument: Some("runtime"),
};

pub static STOP_AGENT: Spelling = Spelling {
    name: "stop agent",
    aliases: &[("kill", 9), ("end agent", 8), ("terminate", 7), ("halt", 6)],
    argument: Some("agent"),
};

pub static CANCEL_AGENT_REQUEST: Spelling = Spelling {
    name: "cancel agent request",
    aliases: &[
        ("cancel the request", 9),
        ("interrupt", 8),
        ("abort", 8),
        ("kill", 7),
        ("stop request", 7),
    ],
    argument: Some("agent"),
};

pub static OPEN_THREAD: Spelling = Spelling {
    name: "open thread",
    aliases: &[
        ("its thread", 8),
        ("open its thread", 9),
        ("conversation", 5),
    ],
    argument: None,
};

pub static OPEN_TRANSCRIPT: Spelling = Spelling {
    name: "open transcript",
    aliases: &[
        ("look into the work", 9),
        ("transcript", 9),
        ("inspect work", 8),
        ("what did it do", 6),
        ("log", 5),
    ],
    argument: None,
};

pub static FILTER_TRANSCRIPT: Spelling = Spelling {
    name: "filter transcript",
    aliases: &[
        ("filter by agent", 9),
        ("narrow transcript", 7),
        ("whole workset", 6),
        ("filter", 6),
    ],
    argument: Some("agent or whole workset"),
};

/// What runs once the agent is known.
pub(crate) type Then = Rc<dyn Fn(Frame, AgentId)>;

/// What a prompt asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask {
    Agent,
    Workset,
}

impl Ask {
    fn noun(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Workset => "workset",
        }
    }
}

/// The directory and the mail, read now.
pub(crate) fn with_names<T>(frame: Frame, model: Model, read: impl FnOnce(&Names) -> T) -> T {
    let map = model.map.peek();
    let mail = crate::mailbox(frame);
    let mail = mail.as_ref().map(|mail| mail.peek());
    read(&Names {
        map: &map,
        mail: mail.as_deref(),
    })
}

/// What the screen in view is about, for the commands.
pub(crate) fn here(frame: Frame, model: Model) -> rho_chat::work::Here {
    let shown = frame
        .here()
        .unwrap_or_else(|| rho_gui_frame::Address::new(rho_gui_frame::DESK, ""));
    let point = frame.point();
    with_names(frame, model, |names| {
        names.work().here(&shown, point.as_ref())
    })
}

/// What a steering command's row shows: the agent with what it does and
/// its runtime, `tide · Flaky clock test · working (opus-high)`.
fn agent_state(names: &Names, agent: AgentId) -> String {
    let label = names.work_name(agent).agent();
    let runtime = names.map.agent_spec(agent).map(|spec| spec.runtime_label());
    let activity = names
        .map
        .agent_facts(agent)
        .runtime
        .map(|heard| heard.state.activity().word().to_owned());
    match (activity, runtime) {
        (Some(activity), Some(runtime)) => format!("{label} · {activity} ({runtime})"),
        (Some(word), None) | (None, Some(word)) => format!("{label} · {word}"),
        (None, None) => label,
    }
}

fn row(target: &Target, names: &Names, ask: Ask) -> rho_gui_frame::Target {
    match (target, ask) {
        (Target::One(agent), Ask::Agent) => rho_gui_frame::Target::Here(agent_state(names, *agent)),
        (Target::One(lead), Ask::Workset) => {
            rho_gui_frame::Target::Here(names.work_name(*lead).work())
        }
        (_, ask) => rho_gui_frame::Target::Pick(ask.noun()),
    }
}

/// Runs `then` on the target when it is one, and otherwise asks which.
/// `named`, words typed after the command's name, picks among them
/// instead.
pub(crate) fn choose(
    frame: Frame,
    model: Model,
    target: &Target,
    ask: Ask,
    named: Option<String>,
    then: Then,
) {
    let agents = match (target, &named) {
        (Target::One(agent), None) => return then(frame, *agent),
        (Target::Among(agents), None) => agents.clone(),
        _ => with_names(frame, model, |names| match ask {
            Ask::Agent => names.work().every_agent(),
            Ask::Workset => names.work().every_workset(),
        }),
    };
    let choices: Rc<Vec<(AgentId, Answer)>> = Rc::new(with_names(frame, model, |names| {
        let work = names.work();
        let mut offered: Vec<_> = agents
            .iter()
            .map(|agent| match ask {
                Ask::Agent => work.agent_choice(*agent),
                Ask::Workset => work.workset_choice(*agent),
            })
            .collect();
        // Two pieces of work may read the same; their codes tell them apart.
        let mut labels: Vec<_> = offered
            .iter_mut()
            .zip(&agents)
            .map(|(choice, agent)| {
                (
                    std::mem::take(&mut choice.label),
                    names.map.agent_code(*agent),
                )
            })
            .collect();
        distinct(&mut labels);
        agents
            .iter()
            .zip(offered.into_iter().zip(labels))
            .map(|(agent, (choice, (label, _)))| {
                (
                    *agent,
                    Answer {
                        keys: String::new(),
                        text: label,
                        word: choice.about,
                        key: agent.encoded(),
                        ..Default::default()
                    },
                )
            })
            .collect()
    }));
    if choices.is_empty() {
        frame.echo(format!("no {}", ask.noun()));
        return;
    }
    let fits = |choices: &[(AgentId, Answer)], line: &str| -> Vec<Answer> {
        let needle = line.trim().to_lowercase();
        choices
            .iter()
            .map(|(_, answer)| answer)
            .filter(|answer| {
                answer.text.to_lowercase().contains(&needle)
                    || answer.word.to_lowercase().contains(&needle)
            })
            .cloned()
            .collect()
    };
    if let Some(named) = &named
        && let [only] = fits(&choices, named).as_slice()
        && let Some((agent, _)) = choices.iter().find(|(_, answer)| answer.key == only.key)
    {
        return then(frame, *agent);
    }
    let question = format!("{}:", ask.noun());
    let offered = choices.clone();
    frame.ask(
        Prompt::new(
            question.clone(),
            move |line| fits(&offered, line),
            move |frame, line, answer| {
                let chosen = answer.and_then(|answer| {
                    choices
                        .iter()
                        .find(|(_, offered)| offered.key == answer.key)
                        .map(|(agent, _)| *agent)
                });
                match chosen {
                    Some(agent) => then(frame, agent),
                    None => frame.echo(format!("{question} none called {:?}", line.trim())),
                }
            },
        )
        .line(named.unwrap_or_default()),
    );
}

/// `then`, once the agent's host can take a command: otherwise the echo
/// line says whether the host is away or was never attached.
pub(crate) fn reached(model: Model, then: Then) -> Then {
    Rc::new(move |frame, agent| {
        let host = model.map.peek().host_of_agent(agent);
        let status = host.and_then(|host| {
            frame
                .hosts()
                .into_iter()
                .find(|view| view.id == host)
                .map(|view| view.status)
        });
        match steering::unreachable(status.as_ref()) {
            Some(why) => frame.echo(why),
            None => then(frame, agent),
        }
    })
}

/// Runs `call` on the tokio runtime, and `then` with what it gave back in
/// the window, whichever screen is in view by then.
pub(crate) fn answered<T: Send + 'static>(
    frame: Frame,
    call: impl Future<Output = T> + Send + 'static,
    then: impl FnOnce(T) + 'static,
) {
    let call = frame.runtime().spawn(call);
    dioxus_vdom::spawn_forever(async move {
        if let Ok(answer) = call.await {
            then(answer);
        }
    });
}

/// Every command about agents and their work, each acting on what the
/// screen in view is about.
pub fn commands(frame: Frame, model: Model) -> Vec<Command> {
    let here = Rc::new(here(frame, model));
    let (steer_row, work_row) = with_names(frame, model, |names| {
        (
            row(&here.steer, names, Ask::Agent),
            row(&here.work, names, Ask::Workset),
        )
    });
    let steering = |spelling: &'static Spelling, act: fn(Frame, Model, AgentId)| {
        let here = here.clone();
        Command::new(spelling, move |frame, _, named| {
            let act: Then = Rc::new(move |frame, agent| act(frame, model, agent));
            choose(
                frame,
                model,
                &here.steer,
                Ask::Agent,
                named,
                reached(model, act),
            );
        })
        .target(steer_row.clone())
    };
    let working = |spelling: &'static Spelling, act: Then| {
        let here = here.clone();
        Command::new(spelling, move |frame, _, named| {
            choose(frame, model, &here.work, Ask::Workset, named, act.clone());
        })
        .target(work_row.clone())
    };
    let mut commands = vec![
        {
            let here = here.clone();
            Command::new(&REWIND_AGENT, move |frame, _, typed| {
                let turns = match typed.as_deref().map(str::trim) {
                    None => Some(1),
                    Some(typed) => typed.parse::<u32>().ok().filter(|turns| *turns > 0),
                };
                let Some(turns) = turns else {
                    frame.echo(format!("{}: give a number of turns", REWIND_AGENT.name));
                    return;
                };
                let act: Then =
                    Rc::new(move |frame, agent| rewind(frame, model, agent, Rewind::Turns(turns)));
                choose(
                    frame,
                    model,
                    &here.steer,
                    Ask::Agent,
                    None,
                    reached(model, act),
                );
            })
            .target(steer_row.clone())
        },
        steering(&COMPACT_AGENT, |frame, model, agent| {
            let label = label(frame, model, agent);
            eval(
                frame,
                model,
                agent,
                "compact agent",
                snippets::compact(agent),
                Some(format!("compacted: {label}")),
            );
        }),
        steering(&RESET_AGENT_CACHE, |frame, model, agent| {
            let label = label(frame, model, agent);
            eval(
                frame,
                model,
                agent,
                "reset agent cache",
                snippets::new_cache_key(agent),
                Some(format!("reset cache: {label}")),
            );
        }),
        {
            let here = here.clone();
            Command::new(&SET_AGENT_RUNTIME, move |frame, _, typed| {
                let act: Then =
                    Rc::new(move |frame, agent| set_runtime(frame, model, agent, typed.clone()));
                choose(
                    frame,
                    model,
                    &here.steer,
                    Ask::Agent,
                    None,
                    reached(model, act),
                );
            })
            .target(steer_row.clone())
        },
        steering(&STOP_AGENT, stop),
        steering(&CANCEL_AGENT_REQUEST, cancel),
        working(
            &OPEN_THREAD,
            Rc::new(move |frame, agent| {
                let thread = with_names(frame, model, |names| {
                    let lead = names.map.workset_lead(agent).unwrap_or(agent);
                    names.agent_thread(lead)
                });
                match thread {
                    Some(thread) => frame.open(thread.address()),
                    None => frame.echo("the work has no thread"),
                }
            }),
        ),
        {
            let here = here.clone();
            Command::new(&FILTER_TRANSCRIPT, move |frame, _, typed| {
                let act: Then =
                    Rc::new(move |frame, agent| filter(frame, model, agent, typed.clone()));
                choose(frame, model, &here.work, Ask::Workset, None, act);
            })
            .target(work_row.clone())
        },
    ];
    commands.push(match here.written.clone() {
        // The step that wrote the message in view.
        Some(written) => {
            let row = label(frame, model, written.agent);
            Command::new(&OPEN_TRANSCRIPT, move |frame, _, _| {
                open_at(frame, model, written.agent, written.mail.id);
            })
            .target(rho_gui_frame::Target::Here(row))
        }
        None => working(
            &OPEN_TRANSCRIPT,
            Rc::new(
                move |frame, agent| match model.map.peek().agent_workset(agent) {
                    Some(workset) => frame.open(Scope::Workset(workset).address()),
                    None => frame.echo("the agent is unavailable"),
                },
            ),
        ),
    });
    commands
}

/// Opens the workset transcript of the agent that wrote `mail`, landing on
/// the step that wrote it once the agent's log holds it.
pub(crate) fn open_at(
    frame: Frame,
    model: Model,
    agent: AgentId,
    mail: rho_agent_types::MessageId,
) {
    let (workset, endpoint) = with_names(frame, model, |names| {
        (names.map.agent_workset(agent), names.endpoint(agent))
    });
    let (Some(workset), Some(endpoint)) = (workset, endpoint) else {
        frame.echo("the agent is unavailable");
        return;
    };
    let scope = Scope::Workset(workset);
    model.land(scope, endpoint, mail);
    frame.open(scope.address());
}

/// The agent as the echo line names it.
pub(crate) fn label(frame: Frame, model: Model, agent: AgentId) -> String {
    with_names(frame, model, |names| names.work_name(agent).agent())
}

/// Takes the agent `back`: its last turns, or every turn after a step of
/// its transcript; it waits for the user.
pub(crate) fn rewind(frame: Frame, model: Model, agent: AgentId, back: Rewind) {
    let Some(link) = model.link_of(agent) else {
        frame.echo(NOT_ATTACHED);
        return;
    };
    let label = label(frame, model, agent);
    answered(
        frame,
        link.call(RewindAgent { agent, back }),
        move |result| match result {
            Ok(undone) => frame.echo(steering::rewound(&label, back, &undone.taken_back)),
            Err(error) => frame.echo(format!("rewind agent: {error:#}")),
        },
    );
}

/// Ends the agent's work; its transcript stays.
fn stop(frame: Frame, model: Model, agent: AgentId) {
    let Some(link) = model.link_of(agent) else {
        frame.echo(NOT_ATTACHED);
        return;
    };
    let label = label(frame, model, agent);
    answered(
        frame,
        link.call(StopAgent { agent }),
        move |reply| match reply {
            Ok(()) => frame.echo(format!("stopped by you: {label}")),
            Err(error) => frame.echo(format!("did not stop {label}: {error:#}")),
        },
    );
}

/// Stops what the agent is asking its model now.
fn cancel(frame: Frame, model: Model, agent: AgentId) {
    let Some(link) = model.link_of(agent) else {
        frame.echo(NOT_ATTACHED);
        return;
    };
    let label = label(frame, model, agent);
    answered(
        frame,
        link.call(Cancel { agent }),
        move |result| match result {
            Ok(CancelResult::WasAsking) => frame.echo(format!("cancelled: {label}")),
            Ok(CancelResult::NoRequest) => frame.echo(format!(
                "not cancelled: {label} · it was not asking its model"
            )),
            Err(error) => frame.echo(format!("cancel agent request: {error:#}")),
        },
    );
}

/// Runs `code` in the agent's workset on its host; the echo says `done`,
/// or what it raised.
fn eval(
    frame: Frame,
    model: Model,
    agent: AgentId,
    action: &'static str,
    code: String,
    done: Option<String>,
) {
    let (Some(link), Some(workset)) = (model.link_of(agent), model.map.peek().agent_workset(agent))
    else {
        frame.echo(NOT_ATTACHED);
        return;
    };
    answered(
        frame,
        link.call(Eval { workset, code }),
        move |reply| match reply {
            Ok(result) => match result.raised() {
                Some(raised) => frame.echo(format!("{action}: {raised}")),
                None => {
                    if let Some(done) = done {
                        frame.echo(done);
                    }
                }
            },
            Err(error) => frame.echo(format!("{action}: {error:#}")),
        },
    );
}

/// Changes the agent's runtime to the one typed after the command's name,
/// or asks which, offering what its host has of the agent's kind.
fn set_runtime(frame: Frame, model: Model, agent: AgentId, typed: Option<String>) {
    let found = with_names(frame, model, |names| {
        let spec = names.map.agent_spec(agent)?;
        let catalogue = names
            .endpoint(agent)
            .and_then(|endpoint| names.mail?.runtime_catalogue(endpoint).cloned());
        let can_change_kind = names
            .map
            .agent_facts(agent)
            .runtime
            .is_some_and(|heard| heard.state.may_change_runtime_kind);
        Some((
            spec.runtime_label(),
            spec.runtime,
            catalogue,
            can_change_kind,
        ))
    });
    let Some((current, kind, catalogue, can_change_kind)) = found else {
        frame.echo("the agent is unavailable");
        return;
    };
    let Some(catalogue) = catalogue else {
        frame.echo("the agent's host has not said its runtimes");
        return;
    };
    let choices = steering::switchable(&catalogue, kind, &current, can_change_kind);
    let change = {
        let current = current.clone();
        move |frame: Frame, input: &str| {
            let input = input.trim();
            if input.is_empty() {
                frame.echo("choose a runtime");
                return;
            }
            match catalogue.label(input) {
                Ok(runtime) => {
                    let done = format!(
                        "runtime: {} · {} (was {current})",
                        label(frame, model, agent),
                        runtime.label(),
                    );
                    eval(
                        frame,
                        model,
                        agent,
                        "set agent runtime",
                        snippets::set_runtime(agent, &runtime),
                        Some(done),
                    );
                }
                Err(error) => frame.echo(format!("set agent runtime: {error}")),
            }
        }
    };
    if let Some(typed) = typed {
        return change(frame, &typed);
    }
    frame.ask(Prompt::new(
        format!("runtime ({current}):"),
        move |line| {
            let needle = line.trim().to_ascii_lowercase();
            choices
                .iter()
                .filter(|runtime| runtime.contains(&needle))
                .map(|runtime| Answer {
                    keys: String::new(),
                    text: runtime.clone(),
                    word: String::new(),
                    key: runtime.clone(),
                    ..Default::default()
                })
                .collect()
        },
        move |frame, line, answer| {
            let input = answer.map_or(line, |answer| answer.key);
            change(frame, &input)
        },
    ));
}

/// Narrows the workset's transcript to one of its agents, or widens it to
/// the whole workset again, in place of the transcript of it in view.
/// `typed`, words after the command's name, names the choice at once.
fn filter(frame: Frame, model: Model, lead: AgentId, typed: Option<String>) {
    const WHOLE: &str = "whole workset";
    let Some(workset) = model.map.peek().agent_workset(lead) else {
        frame.echo("the agent is unavailable");
        return;
    };
    let choices: Rc<Vec<(Scope, Answer)>> = Rc::new(with_names(frame, model, |names| {
        let agents = names.map.workset_agents(workset);
        let mut choices = vec![(
            Scope::Workset(workset),
            Answer {
                keys: String::new(),
                text: WHOLE.to_owned(),
                word: match agents.len() {
                    1 => "1 agent".to_owned(),
                    count => format!("{count} agents"),
                },
                key: WHOLE.to_owned(),
                ..Default::default()
            },
        )];
        choices.extend(agents.into_iter().map(|agent| {
            let choice = names.work().agent_choice(agent);
            (
                Scope::Agent(agent),
                Answer {
                    keys: String::new(),
                    text: choice.label,
                    word: choice.about,
                    key: agent.encoded(),
                    ..Default::default()
                },
            )
        }));
        choices
    }));
    let offered = choices.clone();
    let shown = frame
        .here()
        .and_then(|here| Scope::from_address(&here))
        .and_then(|scope| choices.iter().find(|(held, _)| *held == scope))
        .map_or(WHOLE.to_owned(), |(_, answer)| answer.text.clone());
    let pick = move |frame: Frame, input: &str| {
        let input = input.trim();
        let Some((scope, _)) = choices
            .iter()
            .find(|(_, choice)| choice.key == input || choice.text.eq_ignore_ascii_case(input))
        else {
            frame.echo(format!("{}: none called {input:?}", FILTER_TRANSCRIPT.name));
            return;
        };
        // The filtered transcript takes the place of the one in view.
        let in_view = frame
            .here()
            .and_then(|here| Scope::from_address(&here))
            .is_some_and(|scope| model.map.peek().scope_workset(scope) == Some(workset));
        if in_view {
            frame.close();
        }
        frame.open(scope.address());
    };
    if let Some(typed) = typed {
        return pick(frame, &typed);
    }
    frame.ask(Prompt::new(
        format!("filter ({shown}):"),
        move |line| {
            let needle = line.trim().to_lowercase();
            offered
                .iter()
                .map(|(_, answer)| answer)
                .filter(|answer| answer.text.to_lowercase().contains(&needle))
                .cloned()
                .collect()
        },
        move |frame, line, answer| {
            let input = answer.map_or(line, |answer| answer.key);
            pick(frame, &input)
        },
    ));
}
