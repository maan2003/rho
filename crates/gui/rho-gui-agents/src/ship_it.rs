//! `allow main pushes` (`ship-it`) and `revoke main pushes`, from
//! `window.Commands` only (`agents.flow Allow main pushes`,
//! `specs/SPEC-main-push-leases.md`). A lease names
//! one workset and one repository and ends at a time the user set; the
//! host holds it and Octo asks it before a push of `main`, `master` or a
//! tag, or a pull request merge. What the hosts say is
//! [`rho_chat::main_pushes`]'s; this is where the window grants and ends
//! leases, and publishes those that hold for `Places`' `ship-it:`.

use std::rc::Rc;

use dioxus_native::prelude::*;
use jiff::{SignedDuration, Timestamp};
use rho_agent_hosts::protocol::{AllowMainPushes, AskedIn, RevokeMainPushes};
use rho_agent_types::UnixMs;
use rho_chat::ThreadId;
use rho_chat::main_pushes::{Among, Choice, Target as Lease, choose};
use rho_dealer::Addressed as _;
use rho_gui_frame::{Answer, Command, Frame, Prompt, ShipIt, Spelling, Target, Via};

use crate::model::Model;
use crate::steer::{LOCAL_THREAD, answered, with_names};

pub static ALLOW_MAIN_PUSHES: Spelling = Spelling {
    name: "allow main pushes",
    aliases: &[
        ("ship-it", 9),
        ("ship it", 8),
        ("allow push", 7),
        ("push to main", 6),
        ("merge pr", 4),
    ],
    argument: Some("how long: 30m, 2h, 2d"),
};

pub static REVOKE_MAIN_PUSHES: Spelling = Spelling {
    name: "revoke main pushes",
    aliases: &[("revoke ship-it", 8), ("stop main pushes", 7)],
    argument: None,
};

/// How long a lease lasts when the user names no time.
const LEASE: (&str, SignedDuration) = ("30m", SignedDuration::from_mins(30));

/// The leases that hold, by the threads that meet their workset's agents,
/// for `Places`' `ship-it:`.
pub fn publish(frame: Frame, model: Model) {
    frame.publish(ShipIt(Memo::new(move || {
        let main_pushes = model.main_pushes.read();
        let map = model.map.read();
        let Some(mail) = crate::mailbox(frame) else {
            return Vec::new();
        };
        let mail = mail.read();
        let now = UnixMs::now();
        main_pushes
            .targets(&map, &mail)
            .into_iter()
            .filter(|target| target.leased(now))
            .flat_map(|target| {
                let until = timestamp(target.lease_until.expect("leased"));
                target
                    .threads
                    .into_iter()
                    .map(move |thread| (thread.address(), until))
            })
            .collect()
    })));
}

fn timestamp(at: UnixMs) -> Timestamp {
    Timestamp::from_millisecond(at.0 as i64).unwrap_or(Timestamp::MAX)
}

/// The repositories `allow main pushes` acts on from the place in view:
/// those of the thread in view, the one its label binds too before any
/// git reached it ([`rho_chat::main_pushes::MainPushes::of_thread`]), or
/// every one known when it is no thread or meets none.
fn targets(frame: Frame, model: Model) -> Among {
    let main_pushes = model.main_pushes.peek();
    let thread = frame.here().and_then(|here| ThreadId::from_address(&here));
    with_names(frame, model, |names| {
        let Some(mail) = names.mail else {
            return Among::Everything(Vec::new());
        };
        match thread {
            Some(thread) => match main_pushes.of_thread(names.map, mail, thread) {
                here if here.is_empty() => Among::Everything(main_pushes.targets(names.map, mail)),
                here => Among::Thread(thread, here),
            },
            None => Among::Everything(main_pushes.targets(names.map, mail)),
        }
    })
}

/// Every target `allow main pushes` may act on from the place in view.
fn all_targets(frame: Frame, model: Model) -> Vec<Lease> {
    match targets(frame, model) {
        Among::Thread(_, targets) | Among::Everything(targets) => targets,
    }
}

/// `acme/rho for rho · Flaky clock test`, as the echo line names a lease:
/// the repository and the work its workset does, or the workset itself
/// while no agent of it is known.
fn named(frame: Frame, model: Model, target: &Lease) -> String {
    let work = with_names(frame, model, |names| {
        let lead = target
            .agents
            .first()
            .map(|agent| names.map.workset_lead(*agent).unwrap_or(*agent))?;
        Some(names.work_name(lead).work())
    });
    match work {
        Some(work) => format!("{} for {work}", target.repo),
        None => format!("{} for workset {}", target.repo, target.workset),
    }
}

pub fn commands(frame: Frame, model: Model) -> Vec<Command> {
    let shown = match choose(targets(frame, model)) {
        _ if sealed(frame) => LOCAL_THREAD.to_owned(),
        Choice::Grant(target) => named(frame, model, &target),
        Choice::Ask {
            targets,
            default: Some(at),
        } => format!("{} · pick…", named(frame, model, &targets[at])),
        Choice::Ask { .. } => "pick repo…".to_owned(),
        Choice::Nothing => "no repo reached".to_owned(),
    };
    let now = UnixMs::now();
    let leased: Vec<Lease> = all_targets(frame, model)
        .into_iter()
        .filter(|target| target.leased(now))
        .collect();
    let revoked = match leased.as_slice() {
        _ if sealed(frame) => LOCAL_THREAD.to_owned(),
        [] => "no lease holds".to_owned(),
        [target] => named(frame, model, target),
        _ => "pick lease…".to_owned(),
    };
    vec![
        Command::new(&ALLOW_MAIN_PUSHES, move |frame, via, typed| {
            allow(frame, model, via, typed)
        })
        .target(Target::Shown(shown)),
        Command::new(&REVOKE_MAIN_PUSHES, move |frame, via, _| {
            revoke(frame, model, via)
        })
        .target(Target::Shown(revoked)),
    ]
}

/// A lease is the user's word, typed on the `Commands` line: no key and
/// no other system's [`Frame::run_named`] grants or ends one.
fn from_commands(frame: Frame, via: Via, spelling: &Spelling) -> bool {
    if via != Via::Commands {
        frame.echo(format!("{}: only from Commands", spelling.name));
    }
    via == Via::Commands
}

/// Whether the screen in view is a `🔒` local thread, which no host
/// holds and no lease is granted or ended from.
fn sealed(frame: Frame) -> bool {
    frame
        .here()
        .is_some_and(|here| rho_chat::LocalThreadId::from_address(&here).is_some())
}

fn allow(frame: Frame, model: Model, via: Via, typed: Option<String>) {
    const NAME: &str = ALLOW_MAIN_PUSHES.name;
    if !from_commands(frame, via, &ALLOW_MAIN_PUSHES) {
        return;
    }
    if sealed(frame) {
        return frame.echo(LOCAL_THREAD);
    }
    let typed: String = typed.unwrap_or_default().split_whitespace().collect();
    let (said, lasts) = if typed.is_empty() {
        (LEASE.0.to_owned(), LEASE.1)
    } else {
        match rho_dealer::focus::duration(&typed) {
            Some(lasts) => (typed, lasts),
            None => {
                return frame.echo(format!("{NAME}: {typed:?} is no time · 30m, 2h, 2d"));
            }
        }
    };
    let grant = Rc::new(move |frame: Frame, target: Lease| {
        grant(frame, model, target, said.clone(), lasts)
    });
    match choose(targets(frame, model)) {
        Choice::Grant(target) => grant(frame, target),
        Choice::Ask { targets, default } => pick(
            frame,
            model,
            format!("{NAME} on:"),
            targets,
            default,
            move |frame, target| grant(frame, target),
        ),
        Choice::Nothing => frame.echo(format!(
            "{NAME}: no agent's git has reached a repository through Octo yet"
        )),
    }
}

/// Hands the lease to the target's host, which holds it for `lasts` from
/// when it grants it, on its own clock. The grant is said in the thread it
/// is for ([`Lease::said_in`]), and settles its card through what the user
/// saw there, as a reply does.
fn grant(frame: Frame, model: Model, target: Lease, said: String, lasts: SignedDuration) {
    let Some(link) = frame.link(target.host) else {
        return frame.echo(format!(
            "{}: its host is not attached",
            ALLOW_MAIN_PUSHES.name
        ));
    };
    let call = link.call(AllowMainPushes {
        workset: target.workset,
        repo: target.repo.clone(),
        lasts_ms: lasts.as_millis().max(0) as u64,
        asked: asked_in(frame, &target),
    });
    let name = named(frame, model, &target);
    answered(frame, call, move |answer| match answer {
        Ok(()) => frame.echo(format!("allowed main pushes on {name} · {said}")),
        Err(error) => frame.echo(format!("{}: {error:#}", ALLOW_MAIN_PUSHES.name)),
    });
}

/// The thread the grant is for: the one in view when it meets the
/// target's workset, else the one the user picked the target for; with
/// the card there as far as its column showed it.
fn asked_in(frame: Frame, target: &Lease) -> Option<AskedIn> {
    let here = frame.here().and_then(|here| ThreadId::from_address(&here));
    let thread = target.said_in(here)?;
    let settles = frame.seen_through(&thread.address()).and_then(|seen| {
        let mail = crate::mailbox(frame)?;
        let mail = mail.peek();
        rho_chat::cards::answered(mail.chat(thread.host)?, thread.message, seen)
    });
    Some(AskedIn {
        thread: thread.message,
        settles,
    })
}

fn revoke(frame: Frame, model: Model, via: Via) {
    const NAME: &str = REVOKE_MAIN_PUSHES.name;
    if !from_commands(frame, via, &REVOKE_MAIN_PUSHES) {
        return;
    }
    if sealed(frame) {
        return frame.echo(LOCAL_THREAD);
    }
    let now = UnixMs::now();
    let leased: Vec<Lease> = all_targets(frame, model)
        .into_iter()
        .filter(|target| target.leased(now))
        .collect();
    match leased.len() {
        0 => frame.echo(format!("{NAME}: no lease holds")),
        1 => end(frame, model, leased.into_iter().next().expect("one")),
        _ => pick(
            frame,
            model,
            format!("{NAME} on:"),
            leased,
            None,
            move |frame, target| end(frame, model, target),
        ),
    }
}

/// Ends the lease on its host now.
fn end(frame: Frame, model: Model, target: Lease) {
    let Some(link) = frame.link(target.host) else {
        return frame.echo(format!(
            "{}: its host is not attached",
            REVOKE_MAIN_PUSHES.name
        ));
    };
    let call = link.call(RevokeMainPushes {
        workset: target.workset,
        repo: target.repo.clone(),
    });
    let name = named(frame, model, &target);
    answered(frame, call, move |answer| match answer {
        Ok(true) => frame.echo(format!("revoked main pushes on {name}")),
        Ok(false) => frame.echo(format!("no lease held on {name}")),
        Err(error) => frame.echo(format!("{}: {error:#}", REVOKE_MAIN_PUSHES.name)),
    });
}

/// Asks which of `targets` to act on, `default` first. Each row names the
/// repository, the work its workset does and its agents, and what is
/// known of it: a refusal, a lease, and how many threads share the
/// workset.
fn pick(
    frame: Frame,
    model: Model,
    question: String,
    mut targets: Vec<Lease>,
    default: Option<usize>,
    then: impl Fn(Frame, Lease) + 'static,
) {
    if let Some(at) = default {
        let first = targets.remove(at);
        targets.insert(0, first);
    }
    let now = UnixMs::now();
    let names: Vec<String> = targets
        .iter()
        .map(|target| named(frame, model, target))
        .collect();
    let rows: Rc<Vec<Answer>> = Rc::new(with_names(frame, model, |names_now| {
        targets
            .iter()
            .zip(names)
            .enumerate()
            .map(|(at, (target, name))| {
                let agents: Vec<String> = target
                    .agents
                    .iter()
                    .map(|agent| names_now.map.agent_code(*agent))
                    .collect();
                Answer {
                    text: format!("{name} / {}", agents.join(" ")),
                    word: about(target, now),
                    key: at.to_string(),
                    ..Default::default()
                }
            })
            .collect()
    }));
    let offered = rows.clone();
    frame.ask(Prompt::new(
        question,
        move |line| {
            let needle = line.trim().to_lowercase();
            offered
                .iter()
                .filter(|row| row.text.to_lowercase().contains(&needle))
                .cloned()
                .collect()
        },
        move |frame, line, answer| {
            let chosen = answer
                .and_then(|answer| answer.key.parse::<usize>().ok())
                .and_then(|at| targets.get(at).cloned());
            match chosen {
                Some(target) => then(frame, target),
                None => frame.echo(format!("no repository called {:?}", line.trim())),
            }
        },
    ));
}

/// The quiet word on a target's row: `refused 3m ago · shared with 2
/// threads`.
fn about(target: &Lease, now: UnixMs) -> String {
    let mut said = Vec::new();
    if let Some(until) = target.lease_until.filter(|_| target.leased(now)) {
        said.push(format!(
            "ship-it · {}",
            rho_dealer::focus::left(timestamp(now), timestamp(until))
        ));
    }
    if let Some(at) = target.refused_at {
        said.push(format!(
            "refused {} ago",
            rho_dealer::curve::age(timestamp(at), timestamp(now))
        ));
    }
    if target.threads.len() > 1 {
        said.push(format!("shared with {} threads", target.threads.len()));
    }
    said.join(" · ")
}
