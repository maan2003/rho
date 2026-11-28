//! A push or a fetch that waits for the user's word (`agents.flow Approve
//! a push or a fetch`): at the top of the thread of the work that asks,
//! as an inset in the chat system's thread screen; as the card the thread
//! deals; and `space a` / `space x` on it from the thread or the desk.
//! The requests are [`rho_chat::git`]'s; this is where the window shows
//! and answers them.

use std::collections::BTreeMap;

use dioxus_native::prelude::*;
use rho_agent_hosts::protocol::GitDecision;
use rho_chat::ThreadId;
use rho_chat::git::{GitAsks, HINT, Waiting};
use rho_chat::mailbox::{Delivery, Mailbox};
use rho_dealer::curve::{AGENT_BLOCKED_HEAD_START, Curve};
use rho_dealer::rank::CardKind;
use rho_dealer::{Addressed as _, Claim};
use rho_gui_frame::{
    Answer, Command, Frame, Prompt, ScreenProps, Spelling, Target, Via, use_frame,
};

use crate::model::Model;
use crate::naming::Names;
use crate::steer::{answered, with_names};

pub static APPROVE_PUSH: Spelling = Spelling {
    name: "approve push",
    aliases: &[("approve", 9), ("approve fetch", 8), ("allow push", 6)],
    argument: None,
};

pub static DENY_PUSH: Spelling = Spelling {
    name: "deny push",
    aliases: &[("deny", 9), ("deny fetch", 8), ("refuse push", 7)],
    argument: Some("reply"),
};

/// The thread the user meets the agent behind a request in, once the mail
/// holds that thread ([`rho_chat::git::ask_thread`]).
fn ask_thread(names: &Names, waiting: &Waiting) -> Option<ThreadId> {
    let host = names.map.host_endpoint(waiting.host)?;
    let chat = names.mail?.chat(host)?;
    let agent = waiting.ask.request.agent?;
    let message = rho_chat::git::ask_thread(chat, agent, |agent| {
        names.map.participant(host, agent)?.parent
    })?;
    Some(ThreadId { host, message })
}

/// The requests that wait in `thread`, the oldest first: the one the
/// thread's answers go to leads.
fn asks_in<'a>(names: &Names, asks: &'a GitAsks, thread: ThreadId) -> Vec<(u64, &'a Waiting)> {
    let mut waiting: Vec<_> = asks
        .iter()
        .filter(|(_, waiting)| ask_thread(names, waiting) == Some(thread))
        .collect();
    waiting.sort_by_key(|(id, waiting)| (waiting.ask.requested_at_ms, *id));
    waiting
}

/// A thread with a request that waits is a card that says so, from when
/// its oldest request was asked. The desk lays this over the thread's own
/// claim, whose mail still says what a reply in it settles.
pub fn claims(frame: Frame, model: Model) -> Vec<Claim> {
    let asks = model.asks.read();
    with_names(frame, model, |names| {
        let mut oldest: BTreeMap<ThreadId, (u64, &Waiting)> = BTreeMap::new();
        for (id, waiting) in asks.iter() {
            let Some(thread) = ask_thread(names, waiting) else {
                continue;
            };
            let entry = oldest.entry(thread).or_insert((id, waiting));
            if (waiting.ask.requested_at_ms, id) < (entry.1.ask.requested_at_ms, entry.0) {
                *entry = (id, waiting);
            }
        }
        oldest
            .into_iter()
            .map(|(thread, (id, waiting))| {
                let curve = Curve::Waiting {
                    head_start: AGENT_BLOCKED_HEAD_START,
                    since: waiting.since(),
                };
                let mut claim = Claim::new(
                    thread.address(),
                    curve,
                    CardKind::Approve(waiting.action()),
                    format!("git/{id:016x}"),
                );
                if let Some(chat) = names.mail.and_then(|mail| mail.chat(thread.host)) {
                    claim.title = chat.name(thread.message).unwrap_or_default();
                    let root = chat.root_of(thread.message);
                    claim.context = names
                        .mail
                        .and_then(|mail| mail.project_address(ThreadId { host: thread.host, message: root }))
                        .unwrap_or_default();
                }
                claim
            })
            .collect()
    })
}

/// The thread a verdict is about: the one in view, or the card under the
/// desk's point.
fn thread_here(frame: Frame) -> Option<ThreadId> {
    let address = frame.here()?;
    ThreadId::from_address(&address).or_else(|| ThreadId::from_address(&frame.point()?))
}

/// What waits in `thread`, the oldest first, by id and title.
fn waiting_in(frame: Frame, model: Model, thread: ThreadId) -> Vec<(u64, String)> {
    let asks = model.asks.peek();
    with_names(frame, model, |names| {
        asks_in(names, &asks, thread)
            .into_iter()
            .map(|(id, waiting)| (id, rho_chat::git::title(&waiting.ask)))
            .collect()
    })
}

/// `approve push` (`space a`) and `deny push` (`space x`), on the oldest
/// request in the thread in view or under the desk's point.
pub fn commands(frame: Frame, model: Model) -> Vec<Command> {
    let waiting = thread_here(frame).map(|thread| (thread, waiting_in(frame, model, thread)));
    let target = match &waiting {
        Some((_, asks)) if !asks.is_empty() => Target::Here(asks[0].1.clone()),
        _ => Target::Pick("push"),
    };
    let approve = Command::new(&APPROVE_PUSH, move |frame, via, _| {
        pick(frame, model, via, move |frame, thread, request| {
            decide(frame, model, thread, request, GitDecision::Approve, None)
        })
    })
    .target(target.clone())
    .keys("space a");
    let deny = Command::new(&DENY_PUSH, move |frame, via, words| {
        if via == Via::Keys {
            // `enter` confirms, with the draft's words as the reply.
            if thread_here(frame).is_some_and(|thread| !waiting_in(frame, model, thread).is_empty()) {
                let draft = frame.draft().unwrap_or_default();
                frame.commands_prompt(&format!("{} {}", DENY_PUSH.name, draft.trim()));
            } else {
                frame.echo("not waiting here");
            }
            return;
        }
        pick(frame, model, via, move |frame, thread, request| {
            decide(frame, model, thread, request, GitDecision::Deny, words.clone())
        })
    })
    .target(target)
    .keys("space x");
    let here = waiting.is_some_and(|(_, asks)| !asks.is_empty());
    if here {
        vec![approve.here(), deny.here()]
    } else {
        vec![approve, deny]
    }
}

/// Runs `then` on the oldest request in the thread here; from `Commands`
/// with none here, asks which of every waiting request.
fn pick(frame: Frame, model: Model, via: Via, then: impl Fn(Frame, ThreadId, u64) + 'static) {
    if let Some(thread) = thread_here(frame)
        && let Some((request, _)) = waiting_in(frame, model, thread).first()
    {
        return then(frame, thread, *request);
    }
    if via == Via::Keys {
        frame.echo("not waiting here");
        return;
    }
    let every: Vec<(ThreadId, u64, Answer)> = {
        let asks = model.asks.peek();
        with_names(frame, model, |names| {
            asks.iter()
                .filter_map(|(id, waiting)| {
                    let thread = ask_thread(names, waiting)?;
                    let subject = names
                        .mail
                        .and_then(|mail| mail.chat(thread.host)?.name(thread.message))
                        .unwrap_or_default();
                    Some((
                        thread,
                        id,
                        Answer {
                            keys: String::new(),
                            text: rho_chat::git::title(&waiting.ask),
                            word: subject,
                            key: format!("{id:016x}"),
                            ..Default::default()
                        },
                    ))
                })
                .collect()
        })
    };
    if every.is_empty() {
        frame.echo("nothing waits for your word");
        return;
    }
    let offered: Vec<Answer> = every.iter().map(|(_, _, answer)| answer.clone()).collect();
    frame.ask(Prompt::new(
        "push:",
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
        move |frame, _, answer| {
            let Some((thread, request, _)) = answer.and_then(|answer| {
                every.iter().find(|(_, _, offered)| offered.key == answer.key)
            }) else {
                frame.echo("no match");
                return;
            };
            then(frame, *thread, *request)
        },
    ));
}

/// The user's word on `request` in `thread`, handed to its host. A denial
/// carries `words` to the thread's agents as a reply. The echo line says
/// what came of it.
fn decide(
    frame: Frame,
    model: Model,
    thread: ThreadId,
    request: u64,
    decision: GitDecision,
    words: Option<String>,
) {
    let mut words_sent = false;
    if decision == GitDecision::Deny
        && let Some(words) = words.filter(|words| !words.trim().is_empty())
    {
        match crate::mailbox(frame) {
            Some(mut mail) => {
                // What the user had read is the chat screen's to say; the
                // reply settles nothing it does not answer on its own.
                let delivery = mail.write().reply(thread, words, None);
                if let Some(delivery) = delivery {
                    deliver(frame, mail, delivery);
                }
                words_sent = true;
            }
            None => {
                frame.echo("the mail is not read yet; nothing was denied");
                return;
            }
        }
    }
    let hosts = frame.hosts();
    let mut asks = model.asks;
    let mut said = asks.write().answer(request, decision, |host| {
        hosts
            .iter()
            .find(|view| view.id == host)
            .map_or_else(|| host.to_string(), |view| view.name.clone())
    });
    if words_sent {
        said.push_str(" · your words went with it");
    }
    frame.echo(said);
}

/// Hands a reply to its host and what that frees after it.
fn deliver(frame: Frame, mail: Signal<Mailbox>, delivery: Delivery) {
    let Delivery { endpoint, answer } = delivery;
    answered(frame, answer, move |answer| {
        let mut mail = mail;
        let next = mail.write().delivered(endpoint, answer);
        if let Some(next) = next {
            deliver(frame, mail, next);
        }
    });
}

/// The requests that wait in the thread, at its top: what each would do,
/// and the keys that answer it.
#[allow(non_snake_case)]
pub fn Waiting(ScreenProps { address }: ScreenProps) -> Element {
    let frame = use_frame();
    let model = use_hook(|| {
        frame
            .published::<Model>()
            .expect("the agents system publishes its model at the root")
    });
    let Some(thread) = ThreadId::from_address(&address) else {
        return rsx! {};
    };
    let asks = model.asks.read();
    let map = model.map.read();
    let mail = crate::mailbox(frame);
    let mail = mail.as_ref().map(|mail| mail.read());
    let names = Names {
        map: &map,
        mail: mail.as_deref(),
    };
    let shown: Vec<(u64, Vec<(String, bool)>)> = asks_in(&names, &asks, thread)
        .into_iter()
        .map(|(id, waiting)| {
            let asker = waiting
                .ask
                .request
                .agent
                .map(|agent| {
                    map.participant(thread.host, agent)
                        .map_or_else(|| map.agent_code(agent), |participant| participant.label)
                })
                .unwrap_or_default();
            let asked = crate::clock(rho_agent_types::UnixMs(waiting.ask.requested_at_ms));
            let lines = waiting
                .text(&asker, &asked)
                .split('\n')
                .map(|line| (line.to_owned(), line == HINT))
                .collect();
            (id, lines)
        })
        .collect();
    rsx! {
        for (id, lines) in shown {
            div { key: "{id}", class: "agents-ask",
                for (line, hint) in lines {
                    div { class: if hint { "hint" } else { "line" }, "{line}" }
                }
            }
        }
    }
}

