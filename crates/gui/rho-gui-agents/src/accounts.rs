//! Which Claude account a host's agents run on: `switch claude account`,
//! from `Commands` on every screen. The user picks a host when more than
//! one is attached, then one of the accounts the host has, each with what
//! is left of its allowance, or names it on the line, and the host's
//! agents run on it from their next turn.

use std::future::Future;
use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_agents_client::protocol::{
    ClaudeAccountList, ClaudeAccounts, QuotaSummary, SetClaudeAccount,
};
use rho_agents_client::remote::AgentsLink;
use rho_gui_frame::{Answer, Command, Frame, HostView, Prompt, SWITCH_CLAUDE_ACCOUNT, Target};

use crate::model::Model;

const COMMAND: &str = SWITCH_CLAUDE_ACCOUNT.name;

/// The Claude allowances a host reports for each account, in the order
/// the rate limit chart names them.
const ALLOWANCES: [&str; 3] = ["session", "opus", "fable"];

/// The window's own command: no screen hides it. An account typed after
/// its name is switched to without a prompt, once the host is known. Its
/// row names the host it acts on: while agents wait on an empty
/// allowance, every host they wait on, each switched to the account typed
/// without asking which; otherwise the one host, or the one the user picks.
/// An account typed as `host/account`, as the usage chart names a row
/// with several hosts attached, is switched to on that host alone.
pub fn command(frame: Frame, model: Model) -> Command {
    let empty = empty_hosts(frame);
    let on = match (empty.as_slice(), frame.hosts().as_slice()) {
        (_, []) => "no host attached".to_owned(),
        ([_, ..], _) => empty
            .iter()
            .map(|host| host.name.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        ([], [host]) => host.name.clone(),
        ([], _) => "pick host…".to_owned(),
    };
    Command::new(&SWITCH_CLAUDE_ACCOUNT, move |frame, _, typed| {
        if let Some((host, account)) = typed
            .as_deref()
            .and_then(|typed| on_host(frame.hosts(), typed))
        {
            return accounts(frame, model, host, Some(account));
        }
        let empty = empty_hosts(frame);
        match (typed, empty.is_empty()) {
            (Some(typed), false) => {
                for host in empty {
                    accounts(frame, model, host, Some(typed.clone()));
                }
            }
            (typed, _) => choose_host(frame, move |frame, host| {
                accounts(frame, model, host, typed.clone())
            }),
        }
    })
    .target(Target::Shown(on))
}

/// The host and account of `typed` written `host/account`, when `host` is
/// an attached host's name.
fn on_host(hosts: Vec<HostView>, typed: &str) -> Option<(HostView, String)> {
    let (name, account) = typed.trim().split_once('/')?;
    let host = hosts.into_iter().find(|host| host.name == name)?;
    Some((host, account.to_owned()))
}

/// The attached hosts with agents that wait on an empty Claude allowance.
fn empty_hosts(frame: Frame) -> Vec<HostView> {
    let Some(mailbox) = crate::mailbox(frame) else {
        return Vec::new();
    };
    let empty = mailbox.peek().empty_allowances();
    frame
        .hosts()
        .into_iter()
        .filter(|host| empty.iter().any(|(on, _)| *on == host.id))
        .collect()
}

/// Runs `then` on the one host attached, or on the one the user names.
fn choose_host(frame: Frame, then: impl Fn(Frame, HostView) + 'static) {
    match frame.hosts().as_slice() {
        [] => frame.echo(format!("{COMMAND}: no agent host is attached")),
        [host] => then(frame, host.clone()),
        hosts => {
            let rows: Vec<Answer> = hosts
                .iter()
                .map(|host| Answer {
                    text: host.name.clone(),
                    word: String::new(),
                    keys: String::new(),
                    key: host.name.clone(),
                    ..Default::default()
                })
                .collect();
            frame.ask(Prompt::new(
                "host:",
                move |line| matching(&rows, line),
                move |frame, line, answer| {
                    let name = answer.map_or(line, |answer| answer.key);
                    let name = name.trim();
                    match frame.hosts().into_iter().find(|host| host.name == name) {
                        Some(host) => then(frame, host),
                        None => frame.echo(format!("{COMMAND}: no host called {name}")),
                    }
                },
            ))
        }
    }
}

/// Asks the host its accounts, then switches to the one typed, or asks
/// which with what is left of each.
fn accounts(frame: Frame, model: Model, host: HostView, typed: Option<String>) {
    let name = host.name.clone();
    let Some(link) = frame.link(host.id) else {
        return frame.echo(format!("{COMMAND}: {name} is not attached"));
    };
    let link = AgentsLink::new(link);
    frame.echo(format!("{COMMAND}: asking {name}…"));
    let answer = link.call(ClaudeAccounts);
    crate::steer::answered(frame, answer, move |list| {
        let list = match list {
            Ok(list) => list,
            Err(error) => return frame.echo(format!("{COMMAND}: {name}: {error:#}")),
        };
        // What the host says its agents run on is the usage chart's `★`.
        let mut quotas = model.quotas;
        quotas
            .write()
            .set_claude_account(host.id, list.current.clone());
        let decide = {
            let (link, name, list) = (link.clone(), name.clone(), list.clone());
            move |frame: Frame, input: &str| match switch(&link, &name, &list, input) {
                Ok(answer) => crate::steer::answered(frame, answer, move |(said, current)| {
                    if let Some(current) = current {
                        quotas.write().set_claude_account(host.id, current);
                    }
                    frame.echo(said)
                }),
                Err(refused) => frame.echo(refused),
            }
        };
        if let Some(typed) = typed {
            return decide(frame, &typed);
        }
        let reported = model.quotas.peek().summaries(host.id).to_vec();
        let rows: Rc<Vec<Answer>> = Rc::new(
            account_rows(&list, &reported)
                .into_iter()
                .map(|(account, word)| Answer {
                    text: account.clone(),
                    word,
                    keys: String::new(),
                    key: account,
                    ..Default::default()
                })
                .collect(),
        );
        frame.ask(Prompt::new(
            format!("claude account on {name} ({}):", list.current),
            move |line| matching(&rows, line),
            move |frame, line, answer| decide(frame, &answer.map_or(line, |answer| answer.key)),
        ));
    });
}

fn matching(rows: &[Answer], line: &str) -> Vec<Answer> {
    let needle = line.trim().to_lowercase();
    rows.iter()
        .filter(|row| row.text.to_lowercase().contains(&needle))
        .cloned()
        .collect()
}

/// One row per account the host has, with what it says: which one agents
/// run on now, and what is left of each allowance it last reported.
fn account_rows(list: &ClaudeAccountList, summaries: &[QuotaSummary]) -> Vec<(String, String)> {
    list.accounts
        .iter()
        .map(|account| {
            let mut description = Vec::new();
            if *account == list.current {
                description.push("current".to_owned());
            }
            let mut reported: Vec<&QuotaSummary> = summaries
                .iter()
                .filter(|summary| summary.auth_namespace.as_deref() == Some(account.as_str()))
                .filter(|summary| ALLOWANCES.contains(&summary.model.as_str()))
                .collect();
            reported
                .sort_by_key(|summary| ALLOWANCES.iter().position(|model| *model == summary.model));
            match reported.is_empty() {
                true => description.push("allowance not reported".to_owned()),
                false => description.extend(reported.iter().map(|summary| {
                    format!("{} {}% left", summary.model, summary.remaining_percent)
                })),
            }
            (account.clone(), description.join(" · "))
        })
        .collect()
}

/// Puts `host`'s agents on the account typed or chosen, and answers with
/// what the echo line says once the host has, and the account its agents
/// then run on. Only an account the host
/// listed: a new name would make an account nobody logged in to, and
/// every agent would fail at its next turn.
fn switch(
    link: &AgentsLink,
    host: &str,
    list: &ClaudeAccountList,
    input: &str,
) -> Result<impl Future<Output = (String, Option<String>)> + Send + 'static, String> {
    let name = input.trim();
    if !list.accounts.iter().any(|account| account == name) {
        return Err(format!(
            "{COMMAND}: {host} has no account called {name:?} · log in to it on the host with \
             `rho claude-account login {name}`"
        ));
    }
    let answer = link.call(SetClaudeAccount {
        name: name.to_owned(),
    });
    let host = host.to_owned();
    Ok(async move {
        match answer.await {
            Ok(list) => (
                format!(
                    "{host}: agents run on {} from their next turn",
                    list.current
                ),
                Some(list.current),
            ),
            Err(error) => (format!("{COMMAND}: {host}: {error:#}"), None),
        }
    })
}

#[cfg(test)]
mod tests {
    use rho_agent_hosts::Link;
    use rho_agents_client::protocol::worksets::{Open, Request};
    use rho_rpc::protocol::{Answer, read_frame, write_frame};

    use super::{
        AgentsLink, ClaudeAccountList, QuotaSummary, SetClaudeAccount, account_rows, on_host,
        switch,
    };

    fn accounts(current: &str) -> ClaudeAccountList {
        ClaudeAccountList {
            accounts: vec!["home".to_owned(), "work".to_owned(), "spare".to_owned()],
            current: current.to_owned(),
        }
    }

    fn summary(model: &str, account: Option<&str>, remaining_percent: u8) -> QuotaSummary {
        QuotaSummary {
            model: model.to_owned(),
            auth_namespace: account.map(str::to_owned),
            remaining_percent,
            burn_10m: 0,
            burn_2h: 0,
            burn_1d: 0,
            burn_3d: 0,
            reset_at_unix: None,
        }
    }

    /// Each account says whether agents run on it and what is left of the
    /// allowances it reported, in the chart's order; another account's
    /// report, a GPT one of the same name, or an unnamed one is not its.
    #[test]
    fn each_account_shows_its_own_allowance() {
        let summaries = [
            summary("opus", Some("work"), 18),
            summary("session", Some("work"), 64),
            summary("fable", Some("home"), 90),
            summary("gpt", Some("spare"), 5),
            summary("opus", None, 1),
        ];
        let rows = account_rows(&accounts("work"), &summaries);
        assert_eq!(
            rows,
            [
                ("home".to_owned(), "fable 90% left".to_owned()),
                (
                    "work".to_owned(),
                    "current · session 64% left · opus 18% left".to_owned()
                ),
                ("spare".to_owned(), "allowance not reported".to_owned()),
            ]
        );
    }

    /// The account chosen is the one the host is told to switch to, and
    /// the echo line says the one the host then runs agents on.
    #[test]
    fn choosing_an_account_switches_the_host_to_it() {
        let link = Link::detached();
        let mut streams = link.connect_in_process();
        let agents = AgentsLink::new(link);
        let answer = switch(&agents, "lab", &accounts("home"), " spare ")
            .unwrap_or_else(|refused| panic!("{refused}"));
        let (asked, said) = futures::executor::block_on(async {
            let host = async {
                let mut stream = streams.recv().await.expect("the window dialed");
                let open: rho_rpc::protocol::Open = read_frame(&mut stream).await.unwrap();
                let Open::Request(request) = open.unpack::<Open>().unwrap() else {
                    panic!("a call");
                };
                let Request::SetClaudeAccount(SetClaudeAccount { name }) = &request else {
                    panic!("asked {request:?}");
                };
                write_frame(&mut stream, &Answer::from(Ok(accounts(name))))
                    .await
                    .unwrap();
                request
            };
            futures::join!(host, answer)
        });
        assert_eq!(
            asked,
            Request::SetClaudeAccount(SetClaudeAccount {
                name: "spare".to_owned()
            })
        );
        assert_eq!(
            said,
            (
                "lab: agents run on spare from their next turn".to_owned(),
                Some("spare".to_owned())
            )
        );
    }

    /// A name the host did not list is refused here, before the host is
    /// asked: switching would make an account nobody logged in to.
    #[test]
    fn a_name_the_host_did_not_list_asks_nothing() {
        let link = Link::detached();
        let mut streams = link.connect_in_process();
        let agents = AgentsLink::new(link);
        let refused = switch(&agents, "lab", &accounts("home"), "wrok")
            .err()
            .expect("refused");
        assert_eq!(
            refused,
            "switch claude account: lab has no account called \"wrok\" · log in to it on the \
             host with `rho claude-account login wrok`"
        );
        assert!(streams.try_recv().is_err(), "the host was not dialed");
    }

    /// `host/account` names the host to switch on when `host` is attached;
    /// any other words are an account alone.
    #[test]
    fn an_account_named_with_its_host_is_on_that_host() {
        use rho_agent_hosts::HostId;
        use rho_agent_hosts::hosts::HostStatus;
        use rho_gui_frame::HostView;
        let hosts = || {
            ["lab", "desk"]
                .into_iter()
                .enumerate()
                .map(|(id, name)| HostView {
                    id: HostId(id as u32),
                    key: rho_agent_hosts::AttachTarget::Local {
                        runtime_dir: format!("/run/{name}").into(),
                    }
                    .key(),
                    name: name.to_owned(),
                    status: HostStatus::Online,
                    since: std::time::UNIX_EPOCH,
                })
                .collect::<Vec<_>>()
        };
        let (host, account) = on_host(hosts(), " desk/work ").expect("on desk");
        assert_eq!((host.name.as_str(), account.as_str()), ("desk", "work"));
        assert!(on_host(hosts(), "work").is_none());
        assert!(on_host(hosts(), "home/work").is_none(), "no host is home");
    }

    /// A host that is not there is named with why on the echo line.
    #[test]
    fn a_lost_host_says_why() {
        let answer = switch(&AgentsLink::detached(), "lab", &accounts("home"), "work")
            .unwrap_or_else(|refused| panic!("{refused}"));
        assert_eq!(
            futures::executor::block_on(answer),
            (
                "switch claude account: lab: not connected to an agent host".to_owned(),
                None
            )
        );
    }
}
