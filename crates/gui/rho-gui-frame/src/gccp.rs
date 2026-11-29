//! What the user says about GCCP on a host: the other harnesses whose
//! agents the host's agents may talk to, and the addresses on them its
//! agents accepted. The same as `rho gccp` and
//! `rho iroh approve --role gccp` on the host, from `Commands` on any
//! screen (`hosts.Host`'s `gccp`).

use rho_agent_hosts::protocol::{GccpApprove, GccpContact, GccpList, GccpRemove, GccpState};
use rho_agent_types::AgentId;

use crate::command::{Command, Spelling};
use crate::hosts::{choose_host, when_host_answers};
use crate::prompt::matching;
use crate::{Answer, Frame, HostView, Prompt};

const LIST: &str = "list gccp agents";
const APPROVE: &str = "approve gccp agent";
const REMOVE: &str = "remove gccp agent";

pub(crate) static LIST_GCCP: Spelling = Spelling {
    name: LIST,
    aliases: &[("gccp", 8), ("harnesses", 6), ("endpoint", 5)],
    argument: None,
};

pub(crate) static APPROVE_GCCP: Spelling = Spelling {
    name: APPROVE,
    aliases: &[("trust harness", 7), ("approve harness", 7), ("gccp", 5)],
    argument: None,
};

pub(crate) static REMOVE_GCCP: Spelling = Spelling {
    name: REMOVE,
    aliases: &[("forget gccp address", 7), ("revoke gccp", 7), ("gccp", 4)],
    argument: None,
};

/// The gccp commands, each asking for a host when more than one is
/// attached.
pub(crate) fn commands() -> Vec<Command> {
    vec![
        Command::new(&LIST_GCCP, |frame, _, _| choose_host(frame, LIST, list)),
        Command::new(&APPROVE_GCCP, |frame, _, _| {
            choose_host(frame, APPROVE, approve)
        }),
        Command::new(&REMOVE_GCCP, |frame, _, _| {
            choose_host(frame, REMOVE, remove)
        }),
    ]
}

/// Everything the host says of GCCP, one row each; enter copies the row's
/// id, which is what the other harness's owner or `rho gccp` asks for.
fn list(frame: Frame, host: HostView) {
    let name = host.name.clone();
    when_host_answers(frame, LIST, host, GccpList, move |frame, state| {
        let rows = listed(&name, state, |agent| agent_label(frame, agent));
        let ids = rows.clone();
        frame.ask(Prompt::new(
            format!("gccp on {name} · enter copies:"),
            move |line| matching(&rows, line),
            move |frame, line, answer| {
                let id = answer.map_or(line, |answer| answer.key);
                let id = id.trim();
                if !ids.iter().any(|row| row.key == id) {
                    return frame.echo(format!("{LIST}: nothing on {name} is {id:?}"));
                }
                let copied = frame
                    .shell()
                    .is_some_and(|shell| shell.set_clipboard_text(id.to_owned()).is_ok());
                frame.echo(match copied {
                    true => format!("copied: {id}"),
                    false => format!("{LIST}: the clipboard took nothing · {id}"),
                });
            },
        ));
    });
}

/// The rows of `gccp list`: the host's own endpoint, each harness the user
/// approved, and each address an agent accepted on one. `agent` names an
/// agent by its encoded id.
fn listed(name: &str, state: GccpState, agent: impl Fn(&str) -> String) -> Vec<Answer> {
    let GccpState {
        endpoint,
        hosts,
        contacts,
    } = state;
    let mut rows = vec![match endpoint {
        Some(endpoint) => row(
            endpoint,
            format!("{name} · give it to another harness's owner to approve"),
        ),
        None => row(
            "no endpoint".to_owned(),
            format!("{name} has no iroh endpoint, so it speaks no gccp"),
        ),
    }];
    rows.extend(hosts.into_iter().map(|harness| {
        row(
            harness.endpoint,
            format!("approved harness {:?}", harness.name),
        )
    }));
    rows.extend(contacts.into_iter().map(|contact| {
        let what = format!(
            "{} accepted it as {:?}",
            agent(&contact.agent),
            contact.name
        );
        row(contact.address, what)
    }));
    rows
}

/// A row whose key is the id it shows.
fn row(id: String, word: String) -> Answer {
    Answer {
        text: id.clone(),
        word,
        keys: String::new(),
        key: id,
        ..Default::default()
    }
}

/// Approves a harness under a name, given on one line: approving one
/// again renames it.
fn approve(frame: Frame, host: HostView) {
    let name = host.name.clone();
    frame.ask(Prompt::new(
        format!("approve a gccp harness on {name} · <endpoint id> <name>:"),
        |_| Vec::new(),
        move |frame, line, _| {
            let call = match parse_approve(&line) {
                Ok(call) => call,
                Err(reason) => return frame.echo(format!("{APPROVE}: {reason}")),
            };
            let said = format!(
                "{name}: approved gccp harness {} as {:?}",
                call.endpoint, call.name
            );
            tell(frame, APPROVE, host.clone(), call, said);
        },
    ));
}

/// `<endpoint id> <name>`: the name is the rest of the line, as the user
/// calls the harness.
fn parse_approve(input: &str) -> Result<GccpApprove, &'static str> {
    const HOW: &str = "give the harness's endpoint id, then a name for it";
    let (endpoint, name) = input.trim().split_once(char::is_whitespace).ok_or(HOW)?;
    let name = name.trim();
    if name.is_empty() {
        return Err(HOW);
    }
    Ok(GccpApprove {
        endpoint: endpoint.to_owned(),
        name: name.to_owned(),
    })
}

/// Takes back one agent's acceptance of an address, chosen from what the
/// host says its agents accepted.
fn remove(frame: Frame, host: HostView) {
    let name = host.name.clone();
    let id = host.id;
    when_host_answers(frame, REMOVE, host, GccpList, move |frame, state| {
        if state.contacts.is_empty() {
            return frame.echo(format!(
                "{REMOVE}: no agent on {name} accepted a gccp address"
            ));
        }
        let choices: Vec<(GccpContact, String, Answer)> = state
            .contacts
            .into_iter()
            .map(|contact| {
                let agent = agent_label(frame, &contact.agent);
                let row = row(
                    format!("{agent} {}", contact.address),
                    format!("{:?}", contact.name),
                );
                (contact, agent, row)
            })
            .collect();
        let rows: Vec<Answer> = choices.iter().map(|(_, _, row)| row.clone()).collect();
        frame.ask(Prompt::new(
            format!("remove gccp address on {name}:"),
            move |line| matching(&rows, line),
            move |frame, line, answer| {
                let key = answer.map_or(line, |answer| answer.key);
                let key = key.trim();
                let Some((contact, agent, _)) = choices.iter().find(|(_, _, row)| row.key == key)
                else {
                    return frame.echo(format!("{REMOVE}: no agent on {name} accepted {key:?}"));
                };
                let Some(host) = frame.hosts().into_iter().find(|host| host.id == id) else {
                    return frame.echo(format!("{REMOVE}: {name} is no longer attached"));
                };
                let said = format!("{name}: {agent} no longer accepts {}", contact.address);
                let call = GccpRemove {
                    agent: contact.agent.clone(),
                    address: contact.address.clone(),
                };
                tell(frame, REMOVE, host, call, said);
            },
        ));
    });
}

/// Makes a call that changes the host, and echoes `said` once the host
/// has done it, or why it would not.
fn tell<C: rho_rpc::protocol::Call<Reply = ()>>(
    frame: Frame,
    command: &'static str,
    host: HostView,
    call: C,
    said: String,
) {
    when_host_answers(frame, command, host, call, move |frame, ()| {
        frame.echo(said)
    });
}

/// What the window calls the agent the host names by its id, such as
/// `eng-b8os`; its id when no system holds it.
fn agent_label(frame: Frame, encoded: &str) -> String {
    AgentId::from_encoded(encoded)
        .ok()
        .and_then(|agent| frame.agent_name(agent))
        .unwrap_or_else(|| encoded.to_owned())
}

#[cfg(test)]
mod tests {
    use rho_agent_hosts::protocol::GccpHost;

    use super::*;

    #[test]
    fn approving_takes_the_endpoint_then_the_rest_of_the_line_as_the_name() {
        let call = parse_approve("  ab12cd  their lab harness ").unwrap();
        assert_eq!(call.endpoint, "ab12cd");
        assert_eq!(call.name, "their lab harness");
        assert!(parse_approve("ab12cd").is_err());
        assert!(parse_approve("ab12cd   ").is_err());
        assert!(parse_approve("").is_err());
    }

    #[test]
    fn the_list_is_the_endpoint_then_the_harnesses_then_what_agents_accepted() {
        let state = GccpState {
            endpoint: Some("own9".to_owned()),
            hosts: vec![GccpHost {
                endpoint: "far7".to_owned(),
                name: "far".to_owned(),
            }],
            contacts: vec![GccpContact {
                agent: "enc1".to_owned(),
                address: "eng-x@far".to_owned(),
                name: "x".to_owned(),
            }],
        };
        let rows = listed("lab", state, |agent| format!("named-{agent}"));
        let shown: Vec<(&str, &str)> = rows
            .iter()
            .map(|row| (row.key.as_str(), row.word.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "own9",
                    "lab · give it to another harness's owner to approve"
                ),
                ("far7", "approved harness \"far\""),
                ("eng-x@far", "named-enc1 accepted it as \"x\""),
            ]
        );
        let none = GccpState {
            endpoint: None,
            hosts: Vec::new(),
            contacts: Vec::new(),
        };
        let rows = listed("lab", none, |agent| agent.to_owned());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, "no endpoint");
        assert_eq!(
            rows[0].word,
            "lab has no iroh endpoint, so it speaks no gccp"
        );
    }
}
