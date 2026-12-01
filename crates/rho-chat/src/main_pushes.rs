//! Main pushes as a window holds them (`product/agents.md`, `flow Allow
//! main pushes`): what each host said its worksets' git reached, was
//! refused and holds a lease on, read against the threads the user meets
//! those worksets' agents in. Nothing here draws or asks a host; the
//! window shows [`Mark`]s in a thread's title row and grants from
//! `window.Commands` what [`choose`] picks.

use std::collections::{BTreeMap, BTreeSet};

use rho_agent_hosts::HostId;
use rho_agent_hosts::protocol::{self, Repo, WorksetRepo};
use rho_agent_types::{AgentId, UnixMs, WorksetId};
use rho_agents_client::map::AgentMap;

use crate::ThreadId;
use crate::mailbox::Mailbox;

/// What every attached host last said, while its stream is up.
#[derive(Default)]
pub struct MainPushes {
    hosts: BTreeMap<HostId, protocol::MainPushes>,
}

/// One repository one workset reaches, where the user meets its agents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub host: HostId,
    pub workset: WorksetId,
    pub repo: Repo,
    pub lease_until: Option<UnixMs>,
    pub refused_at: Option<UnixMs>,
    /// The workset's agents, which the prompt names it by.
    pub agents: Vec<AgentId>,
    /// Every thread the user meets those agents in: more than one is a
    /// workset shared across threads, which a grant names first.
    pub threads: Vec<ThreadId>,
}

impl Target {
    /// Whether its lease still holds at `now`.
    pub fn leased(&self, now: UnixMs) -> bool {
        self.lease_until.is_some_and(|until| until > now)
    }
}

/// What a thread's title row says of main pushes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// `ship-it · 28m`: a lease holds until then.
    ShipIt { until: UnixMs },
    /// `main push refused · 3m`: the host refused a main push then, and no
    /// lease came since.
    Refused { at: UnixMs },
}

impl MainPushes {
    /// What `host` now says; `None` once its stream has gone.
    pub fn heard(&mut self, host: HostId, heard: Option<protocol::MainPushes>) {
        match heard {
            Some(heard) => {
                self.hosts.insert(host, heard);
            }
            None => {
                self.hosts.remove(&host);
            }
        }
    }

    pub fn forget_host(&mut self, host: HostId) {
        self.hosts.remove(&host);
    }

    /// Every repository the hosts know a workset reaches, each with the
    /// threads its agents are met in.
    pub fn targets(&self, map: &AgentMap, mail: &Mailbox) -> Vec<Target> {
        let mut targets = Vec::new();
        for (&host, heard) in &self.hosts {
            let Some(endpoint) = map.host_endpoint(host) else {
                continue;
            };
            let chat = mail.chat(endpoint);
            for WorksetRepo {
                workset,
                repo,
                lease_until,
                refused_at,
            } in &heard.repos
            {
                let agents = map.workset_agents(*workset);
                let threads: BTreeSet<ThreadId> = chat
                    .into_iter()
                    .flat_map(|chat| {
                        agents.iter().filter_map(move |agent| {
                            let message = chat.meeting_thread(*agent, |agent| {
                                map.participant(endpoint, agent)?.parent
                            })?;
                            Some(ThreadId {
                                host: endpoint,
                                message,
                            })
                        })
                    })
                    .collect();
                targets.push(Target {
                    host,
                    workset: *workset,
                    repo: repo.clone(),
                    lease_until: *lease_until,
                    refused_at: *refused_at,
                    agents,
                    threads: threads.into_iter().collect(),
                });
            }
        }
        targets
    }

    /// The targets of `thread`: those whose workset's agents it meets.
    pub fn of_thread(&self, map: &AgentMap, mail: &Mailbox, thread: ThreadId) -> Vec<Target> {
        self.targets(map, mail)
            .into_iter()
            .filter(|target| target.threads.contains(&thread))
            .collect()
    }
}

/// What a thread with `targets` is marked with at `now`: the lease that
/// holds longest, or else the latest refusal.
pub fn mark(targets: &[Target], now: UnixMs) -> Option<Mark> {
    let lease = targets
        .iter()
        .filter(|target| target.leased(now))
        .filter_map(|target| target.lease_until)
        .max();
    if let Some(until) = lease {
        return Some(Mark::ShipIt { until });
    }
    targets
        .iter()
        .filter_map(|target| target.refused_at)
        .max()
        .map(|at| Mark::Refused { at })
}

/// What `allow main pushes` does with targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// One workset and one repository, met in the thread in view alone:
    /// grant it.
    Grant(Target),
    /// Ask the user to pick or confirm, `default` first.
    Ask {
        targets: Vec<Target>,
        default: Option<usize>,
    },
    /// No repository is known.
    Nothing,
}

/// What a grant chooses among: the targets of the thread in view, or,
/// off a thread or from one that meets no workset that reached a
/// repository, every target known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Among {
    Thread(ThreadId, Vec<Target>),
    Everything(Vec<Target>),
}

/// The target a grant defaults to: the most recently refused, else the
/// only one. It is granted at once only when it is the thread in view's
/// and unambiguous: refused (or the only one there is) in a workset no
/// other thread shares. Anything else is confirmed: a shared workset,
/// several targets with no refusal, and every target chosen from outside
/// its thread, so a grant never reaches another thread's workset unasked.
pub fn choose(among: Among) -> Choice {
    let (thread, targets) = match among {
        Among::Thread(thread, targets) => (Some(thread), targets),
        Among::Everything(targets) => (None, targets),
    };
    if targets.is_empty() {
        return Choice::Nothing;
    }
    let refused = targets
        .iter()
        .enumerate()
        .filter_map(|(at, target)| Some((target.refused_at?, at)))
        .max()
        .map(|(_, at)| at);
    let default = refused.or((targets.len() == 1).then_some(0));
    match default {
        Some(at) if thread.is_some_and(|thread| targets[at].threads == [thread]) => {
            Choice::Grant(targets.into_iter().nth(at).expect("chosen from them"))
        }
        default => Choice::Ask { targets, default },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workset(n: u8) -> WorksetId {
        WorksetId([n; 6])
    }

    fn thread(n: u64) -> ThreadId {
        ThreadId {
            host: rho_agent_types::EndpointId([7; 32]),
            message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(n)),
        }
    }

    fn target(n: u8, repo: &str, threads: &[u64]) -> Target {
        Target {
            host: HostId(0),
            workset: workset(n),
            repo: Repo::parse(repo).unwrap(),
            lease_until: None,
            refused_at: None,
            agents: Vec::new(),
            threads: threads.iter().map(|n| thread(*n)).collect(),
        }
    }

    /// One workset, one repository, one thread: granted at once.
    #[test]
    fn one_unshared_target_is_granted_directly() {
        let only = target(1, "acme/rho", &[1]);
        assert_eq!(
            choose(Among::Thread(thread(1), vec![only.clone()])),
            Choice::Grant(only)
        );
        assert_eq!(
            choose(Among::Thread(thread(1), Vec::new())),
            Choice::Nothing
        );
    }

    /// Of several, the one refused last is the default, and granted at
    /// once; not the first, nor one refused earlier.
    #[test]
    fn the_last_refused_repo_is_the_default() {
        let mut first = target(1, "acme/rho", &[1]);
        first.refused_at = Some(UnixMs(10));
        let mut last = target(1, "acme/docs", &[1]);
        last.refused_at = Some(UnixMs(20));
        let never = target(2, "acme/site", &[1]);
        assert_eq!(
            choose(Among::Thread(thread(1), vec![first, never, last.clone()])),
            Choice::Grant(last)
        );
    }

    /// Several targets and no refusal: the user picks, with no default.
    #[test]
    fn several_repos_ask() {
        let targets = vec![target(1, "acme/rho", &[1]), target(2, "acme/docs", &[1])];
        assert_eq!(
            choose(Among::Thread(thread(1), targets.clone())),
            Choice::Ask {
                targets,
                default: None
            }
        );
    }

    /// A workset shared by two threads is confirmed first, even when it is
    /// the only target and was just refused.
    #[test]
    fn a_shared_workset_forces_the_prompt() {
        let mut shared = target(1, "acme/rho", &[1, 2]);
        shared.refused_at = Some(UnixMs(5));
        assert_eq!(
            choose(Among::Thread(thread(1), vec![shared.clone()])),
            Choice::Ask {
                targets: vec![shared],
                default: Some(0)
            }
        );
    }

    /// From outside a thread, even one refused target in one thread is
    /// confirmed, not granted: the user may not know which thread's
    /// workset it is. A workset met in no thread is confirmed too.
    #[test]
    fn a_grant_from_outside_the_thread_always_asks() {
        let mut theirs = target(1, "acme/rho", &[2]);
        theirs.refused_at = Some(UnixMs(5));
        let ask = Choice::Ask {
            targets: vec![theirs.clone()],
            default: Some(0),
        };
        assert_eq!(choose(Among::Everything(vec![theirs.clone()])), ask);
        let mut nowhere = theirs;
        nowhere.threads.clear();
        assert_eq!(
            choose(Among::Thread(thread(2), vec![nowhere.clone()])),
            Choice::Ask {
                targets: vec![nowhere],
                default: Some(0)
            }
        );
    }

    /// A holding lease marks the thread, the longest of them; one that has
    /// ended does not, and the latest refusal shows instead.
    #[test]
    fn a_thread_is_marked_by_its_lease_else_its_refusal() {
        let now = UnixMs(1_000);
        let mut short = target(1, "acme/rho", &[1]);
        short.lease_until = Some(UnixMs(2_000));
        let mut long = target(1, "acme/docs", &[1]);
        long.lease_until = Some(UnixMs(9_000));
        assert_eq!(
            mark(&[short.clone(), long], now),
            Some(Mark::ShipIt {
                until: UnixMs(9_000)
            })
        );
        let mut ended = short;
        ended.lease_until = Some(now);
        ended.refused_at = Some(UnixMs(400));
        let mut refused = target(2, "acme/site", &[1]);
        refused.refused_at = Some(UnixMs(700));
        assert_eq!(
            mark(&[ended.clone(), refused], now),
            Some(Mark::Refused { at: UnixMs(700) })
        );
        ended.refused_at = None;
        assert_eq!(mark(&[ended], now), None);
    }
}
