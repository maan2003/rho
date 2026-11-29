//! A push or a fetch that waits for the user's word (`agents.flow Approve
//! a push or a fetch`): below the draft of the thread of the work that
//! asks, as an inset in the chat system's thread screen; as the card the
//! thread deals; and `space a` / `space x` on it in that thread, where it
//! is read.
//! The requests are [`rho_chat::git`]'s; this is where the window shows
//! and answers them.

use std::collections::BTreeMap;

use dioxus_native::prelude::*;
use rho_agent_hosts::hosts::{HostsAway, Reach};
use rho_agent_hosts::protocol::GitDecision;
use rho_chat::ThreadId;
use rho_chat::git::{GitAsks, HINT, Waiting};
use rho_chat::mailbox::{Delivery, Mailbox};
use rho_dealer::curve::{AGENT_BLOCKED_HEAD_START, Curve};
use rho_dealer::facts::Seen;
use rho_dealer::rank::CardKind;
use rho_dealer::{Addressed as _, Claim};
use rho_gui_frame::{
    Address, Command, DEAL_NEXT, DESK, Frame, ScreenProps, Spelling, Target, Via, use_frame,
    use_shown_memo,
};

use crate::model::Model;
use crate::naming::Names;
use crate::steer::{answered, with_names};

pub static APPROVE_PUSH: Spelling = Spelling {
    name: "approve push",
    aliases: &[("approve", 9), ("allow push", 7), ("approve fetch", 6)],
    argument: None,
};

pub static DENY_PUSH: Spelling = Spelling {
    name: "deny push",
    aliases: &[
        ("deny", 9),
        ("refuse push", 7),
        ("reject push", 7),
        ("deny fetch", 6),
    ],
    // Only the thread's draft goes with a denial; the line only checks it.
    argument: Some("the draft's words, which go with the denial"),
};

/// The thread a request shows in ([`rho_chat::git::waiting_thread`]).
fn ask_thread(names: &Names, waiting: &Waiting) -> Option<ThreadId> {
    rho_chat::git::waiting_thread(names.map, names.mail?, waiting)
}

/// The requests that wait in `thread`, the oldest first.
fn asks_in<'a>(names: &Names, asks: &'a GitAsks, thread: ThreadId) -> Vec<(u64, &'a Waiting)> {
    names
        .mail
        .map_or_else(Vec::new, |mail| asks.waiting_in(names.map, mail, thread))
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
                        .and_then(|mail| {
                            mail.project_address(ThreadId {
                                host: thread.host,
                                message: root,
                            })
                        })
                        .unwrap_or_default();
                }
                claim
            })
            .collect()
    })
}

/// The thread in view, when it is one. A push is answered only on its own
/// thread, where it is read; never from the desk or another screen.
fn thread_here(frame: Frame) -> Option<ThreadId> {
    ThreadId::from_address(&frame.here()?)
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

/// The thread of the oldest push that waits anywhere, which `approve push`
/// and `deny push` open from elsewhere for the user to read first.
fn first_waiting(frame: Frame, model: Model) -> Option<ThreadId> {
    let asks = model.asks.peek();
    with_names(frame, model, |names| {
        asks.iter()
            .filter_map(|(id, waiting)| {
                Some((
                    (waiting.ask.requested_at_ms, id),
                    ask_thread(names, waiting)?,
                ))
            })
            .min_by_key(|(oldest, _)| *oldest)
            .map(|(_, thread)| thread)
    })
}

/// Why the push `request` takes no answer now: its host is away, and an
/// answer never waits offline for it (`deal.Verdict`).
fn refused(frame: Frame, model: Model, request: u64) -> Option<String> {
    let host = model
        .asks
        .peek()
        .iter()
        .find(|(id, _)| *id == request)
        .map(|(_, waiting)| waiting.host)?;
    let view = frame.hosts().into_iter().find(|view| view.id == host)?;
    matches!(Reach::of(&view.status), Reach::Away | Reach::NeedsYou)
        .then(|| format!("{} away · approve when it is back", view.name))
}

/// `approve push` (`space a`) and `deny push` (`space x`) answer the
/// oldest push in the thread in view. From anywhere else `Commands` opens
/// the thread of the oldest push to be read first, and the keys say no
/// push is here.
pub fn commands(frame: Frame, model: Model) -> Vec<Command> {
    let here =
        thread_here(frame).and_then(|thread| waiting_in(frame, model, thread).into_iter().next());
    let elsewhere = here.is_none() && first_waiting(frame, model).is_some();
    let target = |verb: &str| match (&here, elsewhere) {
        (Some((_, title)), _) => Target::Here(title.clone()),
        (None, true) => Target::Shown(format!("open thread to {verb}")),
        (None, false) => Target::Shown("no push waits".to_owned()),
    };
    let approve = Command::new(&APPROVE_PUSH, move |frame, via, _| {
        let Some((thread, request)) = on_screen(frame, model, via, &APPROVE_PUSH) else {
            return;
        };
        decide(frame, model, thread, request, GitDecision::Approve)
    })
    .target(target("approve"))
    .keys("space a");
    let deny = Command::new(&DENY_PUSH, move |frame, via, typed| {
        let Some((thread, request)) = on_screen(frame, model, via, &DENY_PUSH) else {
            return;
        };
        let draft = draft_of(frame, thread);
        if via == Via::Keys {
            // `enter` confirms, with the draft's words to go with it.
            frame.commands_prompt(&format!("{} {}", DENY_PUSH.name, words(&draft).join(" ")));
            return;
        }
        // Words on the line that are not the draft's would be lost.
        let typed = typed.unwrap_or_default();
        if !words(&typed).is_empty() && words(&typed) != words(&draft) {
            frame.echo("deny push: only the draft's words go with it · write them in the draft");
            return;
        }
        decide(frame, model, thread, request, GitDecision::Deny)
    })
    .target(target("deny"))
    .keys("space x");
    match here {
        Some(_) => vec![approve.here(), deny.here()],
        None => vec![approve, deny],
    }
}

fn words(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

/// The thread's draft, as the mailbox keeps it.
fn draft_of(frame: Frame, thread: ThreadId) -> String {
    crate::mailbox(frame)
        .map(|mail| mail.peek().draft(thread).to_owned())
        .unwrap_or_default()
}

/// The thread in view and the oldest push in it, when the push is there
/// to answer. Otherwise the echo line says why; from `Commands`, the
/// thread of the oldest push opens to be read.
fn on_screen(frame: Frame, model: Model, via: Via, spelling: &Spelling) -> Option<(ThreadId, u64)> {
    let here = thread_here(frame)
        .and_then(|thread| Some((thread, waiting_in(frame, model, thread).first()?.0)));
    if let Some((_, request)) = here
        && let Some(reason) = refused(frame, model, request)
    {
        frame.echo(reason);
        return None;
    }
    if here.is_some() {
        return here;
    }
    match (via, first_waiting(frame, model)) {
        (Via::Keys, _) => frame.echo("no push here"),
        (Via::Commands, Some(thread)) => {
            frame.open(thread.address());
            frame.echo(format!(
                "{}: the push is on screen · read it, then answer",
                spelling.name
            ));
        }
        (Via::Commands, None) => frame.echo(format!("{}: no push waits", spelling.name)),
    }
    None
}

/// The user's word on `request` in `thread`, handed to its host. A denial
/// carries what the thread's draft holds to its agents, as a reply that
/// settles the thread as far as it has come, and the draft empties. The
/// thread is put away and the next card dealt; the echo line says what
/// came of it.
fn decide(frame: Frame, model: Model, thread: ThreadId, request: u64, decision: GitDecision) {
    let mut words_sent = false;
    if decision == GitDecision::Deny {
        let Some(mut mail) = crate::mailbox(frame) else {
            frame.echo("the mail is not read yet; nothing was denied");
            return;
        };
        let draft = mail.peek().draft(thread).trim().to_owned();
        if !draft.is_empty() {
            let seen = mail
                .peek()
                .chat(thread.host)
                .and_then(|chat| chat.newest_in(thread.message))
                .map(|(seq, _)| Seen::Topic(seq.0));
            let delivery = mail.write().reply(thread, draft, seen);
            if let Some(delivery) = delivery {
                deliver(frame, mail, delivery);
            }
            words_sent = true;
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
    put_away(frame, thread, said);
}

/// Says `said`, and when the thread is in view, closes it and deals the
/// next card, which is the thread again while anything in it still waits;
/// the last card put away says the deal is empty too. An answer is no
/// skip: one the thread had is forgotten.
fn put_away(frame: Frame, thread: ThreadId, said: String) {
    let address = thread.address();
    if frame.attention().peek().skips.contains(&address) {
        frame.attention().write().skips.clear(&address);
    }
    if frame.here() != Some(address) {
        return frame.echo(said);
    }
    // Dealt from the desk, so the place the close lands on is not passed
    // over as if skipped.
    frame.close();
    frame.open(Address::new(DESK, ""));
    frame.run_named(DEAL_NEXT.name, None);
    if frame.here().is_some_and(|here| here.kind() == DESK) {
        let hosts = frame.hosts();
        let away =
            HostsAway::from_statuses(hosts.iter().map(|host| (host.name.as_str(), &host.status)));
        return frame.echo(format!("{said} · {}", away.nothing_waits(None)));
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
    // Read apart from drawing them: mail that moves nothing that waits
    // here, as most does, does not draw them again, and a hidden thread
    // reads them once it is in view. A screen's place is the same for as
    // long as it is mounted.
    let thread = ThreadId::from_address(&address);
    let shown = use_shown_memo(move || -> Vec<(u64, Vec<(String, bool)>)> {
        let Some(thread) = thread else {
            return Vec::new();
        };
        let asks = model.asks.read();
        let map = model.map.read();
        let mail = crate::mailbox(frame);
        let mail = mail.as_ref().map(|mail| mail.read());
        let names = Names {
            map: &map,
            mail: mail.as_deref(),
        };
        asks_in(&names, &asks, thread)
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
            .collect()
    });
    let shown = shown.read().clone();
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
