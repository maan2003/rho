//! The hosts commands (`hosts.Host`): attach a host, detach one, and list
//! them with how each is. What is attached is written down, so the next
//! start attaches the same hosts.

use std::sync::Arc;

use blitz_traits::shell::ShellProvider;
use dioxus_native::prelude::*;
use rho_agent_hosts::HostSpec;
use rho_agent_hosts::hosts::{HostStatus, status_words};
use rho_rpc::protocol::Call;

use crate::command::{Command, Spelling, Target};
use crate::{Answer, Frame, HostView, Prompt};

pub(crate) static ATTACH_HOST: Spelling = Spelling {
    name: "attach host",
    aliases: &[
        ("attach", 9),
        ("connect host", 8),
        ("add host", 8),
        ("connect", 6),
        ("ssh", 4),
    ],
    argument: Some("name=local, name=iroh:<id>@<ssh host> or name=iroh:<id>"),
};

pub(crate) static DETACH_HOST: Spelling = Spelling {
    name: "detach host",
    aliases: &[
        ("detach", 9),
        ("disconnect host", 8),
        ("remove host", 8),
        ("disconnect", 6),
        ("forget host", 5),
    ],
    argument: Some("host"),
};

pub(crate) static LIST_HOSTS: Spelling = Spelling {
    name: "list hosts",
    aliases: &[
        ("hosts", 9),
        ("machines", 6),
        ("reconnect", 6),
        ("enroll", 5),
        ("status", 3),
    ],
    argument: None,
};

/// What attaching a host asks: the name and the way to reach it, on one
/// line, in the form the line takes.
const ATTACH_QUESTION: &str = "attach host · name=local (this machine), \
     name=iroh:<id>@<ssh host> (ssh), or name=iroh:<id> (security key):";

/// The commands about the hosts this window is attached to.
pub(crate) fn commands(frame: Frame) -> Vec<Command> {
    let hosts = frame.hosts();
    let detach_target = match hosts.as_slice() {
        [] => Target::Shown("no host attached".to_owned()),
        [host] => Target::Here(host.name.clone()),
        _ => Target::Pick("host"),
    };
    let listed = match hosts.as_slice() {
        [] => "no host attached".to_owned(),
        [host] => format!("{} · {}", host.name, status_words(&host.status)),
        many => format!("{} attached", many.len()),
    };
    vec![
        Command::new(&ATTACH_HOST, |frame, _, argument| match argument {
            Some(spec) => attach(frame, &spec),
            None => frame.ask(Prompt::new(
                ATTACH_QUESTION,
                |_| Vec::new(),
                |frame, line, _| attach(frame, &line),
            )),
        }),
        Command::new(&DETACH_HOST, |frame, _, argument| match argument {
            Some(name) => detach(frame, &name),
            None => frame.ask(Prompt::new(
                "detach host:",
                move |line| answers(frame, line),
                |frame, line, answer| {
                    detach(frame, &answer.map_or(line, |answer| answer.key));
                },
            )),
        })
        .target(detach_target),
        Command::new(&LIST_HOSTS, |frame, _, _| {
            if frame.hosts().is_empty() {
                return frame.echo("list hosts: no agent host is attached");
            }
            frame.ask(Prompt::new(
                "hosts · enter dials, enrolls or says how it is:",
                move |line| answers(frame, line),
                |frame, line, answer| {
                    let name = answer.map_or(line, |answer| answer.key);
                    let name = name.trim();
                    match frame.hosts().into_iter().find(|host| host.name == name) {
                        Some(host) => pick(frame, &host),
                        None => frame.echo(format!("list hosts: no host called {name}")),
                    }
                },
            ));
        })
        .target(Target::Shown(listed)),
    ]
}

impl Frame {
    /// A pairing link from outside the window (a second rho-gui, the
    /// desktop): asks the user what to call its host, and attaches it under
    /// that name. Nothing attaches unless they answer.
    pub fn ask_host_name(self, link: String) {
        self.ask(Prompt::new(
            "name this host:",
            |_| Vec::new(),
            move |frame, name, _| attach(frame, &format!("{}={link}", name.trim())),
        ));
    }
}

/// `lab=local` and the like: attaches it, or says why the line is not a
/// host.
fn attach(frame: Frame, spec: &str) {
    match HostSpec::parse(spec.trim(), "rho") {
        Ok(spec) => frame.attach(spec),
        Err(error) => frame.echo(format!("attach host: {error}")),
    }
}

fn detach(frame: Frame, name: &str) {
    let name = name.trim();
    match frame.hosts().into_iter().find(|host| host.name == name) {
        Some(host) => {
            frame.detach(host.id);
            frame.echo(format!("detached: {name}"));
        }
        None => frame.echo(format!("detach host: no host called {name}")),
    }
}

/// The attached hosts whose names hold the line, each with how it is.
pub(crate) fn answers(frame: Frame, line: &str) -> Vec<Answer> {
    frame
        .hosts()
        .into_iter()
        .filter(|host| host.name.contains(line.trim()))
        .map(|host| Answer {
            text: host.name.clone(),
            word: status_words(&host.status),
            keys: String::new(),
            key: host.name,
            ..Default::default()
        })
        .collect()
}

/// What choosing a host in `list hosts` does: a host that does not trust
/// this device puts its enrollment command on the clipboard, to run on the
/// host; one that is away dials again now; one that answers says so.
fn pick(frame: Frame, host: &HostView) {
    let name = &host.name;
    let said = match &host.status {
        HostStatus::Unenrolled(command) => {
            let copied = frame
                .shell()
                .is_some_and(|shell| shell.set_clipboard_text(command.clone()).is_ok());
            if copied {
                format!("copied: {command} · run it on {name}")
            } else {
                format!("run it on {name}: {command}")
            }
        }
        HostStatus::Disconnected(_) | HostStatus::Recovering(_) => {
            frame.dial_again(host.id);
            format!("{name}: dialing again")
        }
        status @ (HostStatus::Online | HostStatus::Connecting) => {
            format!("{name}: {}", status_words(status))
        }
    };
    frame.echo(said);
}

/// The window's shell, for the clipboard.
pub(crate) type Shell = Arc<dyn ShellProvider>;

/// Runs `then` on the one host attached, or on the one the user names.
pub(crate) fn choose_host(frame: Frame, command: &'static str, then: fn(Frame, HostView)) {
    match frame.hosts().as_slice() {
        [] => frame.echo(format!("{command}: no agent host is attached")),
        [host] => then(frame, host.clone()),
        _ => frame.ask(Prompt::new(
            "host:",
            move |line| answers(frame, line),
            move |frame, line, answer| {
                let name = answer.map_or(line, |answer| answer.key);
                let name = name.trim();
                match frame.hosts().into_iter().find(|host| host.name == name) {
                    Some(host) => then(frame, host),
                    None => frame.echo(format!("{command}: no host called {name}")),
                }
            },
        )),
    }
}

/// Asks `host` `call` and hands the answer to `then`, saying meanwhile
/// that it asks, and after, why the host did not answer. An answer that
/// comes while another prompt is open is not put over it.
pub(crate) fn when_host_answers<C: Call>(
    frame: Frame,
    command: &'static str,
    host: HostView,
    call: C,
    then: impl FnOnce(Frame, C::Reply) + 'static,
) {
    let name = host.name;
    let Some(link) = frame.link(host.id) else {
        return frame.echo(format!("{command}: {name} is not attached"));
    };
    frame.echo(format!("{command}: asking {name}…"));
    let answer = frame.runtime().spawn(link.call(call));
    spawn(async move {
        match answer.await {
            Err(error) => frame.echo(format!("{command}: {name}: {error}")),
            Ok(Err(error)) => frame.echo(format!("{command}: {name}: {error:#}")),
            Ok(Ok(_)) if frame.is_asking() => frame.echo(format!(
                "{command}: {name} answered while another prompt was open · run it again"
            )),
            Ok(Ok(answer)) => then(frame, answer),
        }
    });
}
