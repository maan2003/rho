//! Main pushes as a window holds them (`product/agents.md`, `flow Allow
//! main pushes`): what each host said its worksets' git reached, was
//! refused and holds a lease on, read against the threads the user meets
//! those worksets' agents in. Nothing here draws or asks a host; the
//! window shows [`Mark`]s in a thread's title row and grants from
//! `window.Commands` what [`choose`] picks.

use std::collections::{BTreeMap, BTreeSet};

use rho_agent_hosts::HostId;
use rho_agent_hosts::protocol::{self, Repo, WorksetRepo};
use rho_agent_types::{AgentId, LabelBinding, UnixMs, WorksetId};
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

    /// The thread a grant to it is said in, and settles: the thread in
    /// view (`here`) when the workset is met there, else the one thread it
    /// is met in, which the user picked it for, never the unrelated thread
    /// in view. Met in several threads, none: the host says it where the
    /// agent it answers works.
    pub fn said_in(&self, here: Option<ThreadId>) -> Option<ThreadId> {
        match (
            here.filter(|here| self.threads.contains(here)),
            &self.threads[..],
        ) {
            (Some(here), _) => Some(here),
            (None, [only]) => Some(*only),
            (None, _) => None,
        }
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
                let threads = chat
                    .map(|chat| meeting_threads(map, chat, endpoint, &agents))
                    .unwrap_or_default();
                targets.push(Target {
                    host,
                    workset: *workset,
                    repo: repo.clone(),
                    lease_until: *lease_until,
                    refused_at: *refused_at,
                    agents,
                    threads,
                });
            }
        }
        targets
    }

    /// The targets of `thread`: those whose workset's agents it meets,
    /// and before any of their git reached it, the GitHub repository a
    /// label of the thread binds for each workset of the agents it meets,
    /// so a lease can be granted before a push is refused.
    pub fn of_thread(&self, map: &AgentMap, mail: &Mailbox, thread: ThreadId) -> Vec<Target> {
        let mut targets: Vec<Target> = self
            .targets(map, mail)
            .into_iter()
            .filter(|target| target.threads.contains(&thread))
            .collect();
        let Some(chat) = mail.chat(thread.host) else {
            return targets;
        };
        let Some(host) = map
            .hosts()
            .map(|(host, _)| host)
            .find(|host| map.host_endpoint(*host) == Some(thread.host))
        else {
            return targets;
        };
        let bound: BTreeSet<Repo> = chat
            .labels_of(thread.message)
            .iter()
            .filter_map(|label| match chat.binding(label)? {
                LabelBinding::Repo(address) => Repo::on_github(address),
                _ => None,
            })
            .collect();
        let worksets: BTreeSet<WorksetId> = map
            .host_agents(host)
            .into_iter()
            .filter(|agent| meeting_threads(map, chat, thread.host, &[*agent]) == [thread])
            .filter_map(|agent| map.agent_workset(agent))
            .collect();
        for workset in worksets {
            for repo in &bound {
                if targets
                    .iter()
                    .any(|target| target.workset == workset && target.repo == *repo)
                {
                    continue;
                }
                let agents = map.workset_agents(workset);
                let threads = meeting_threads(map, chat, thread.host, &agents);
                targets.push(Target {
                    host,
                    workset,
                    repo: repo.clone(),
                    lease_until: None,
                    refused_at: None,
                    agents,
                    threads,
                });
            }
        }
        targets
    }
}

/// The threads of `endpoint`'s `chat` the user meets `agents` in, each
/// once: an agent another made is met in its maker's.
fn meeting_threads(
    map: &AgentMap,
    chat: &crate::HostChat,
    endpoint: rho_agent_types::EndpointId,
    agents: &[AgentId],
) -> Vec<ThreadId> {
    let threads: BTreeSet<ThreadId> = agents
        .iter()
        .filter_map(|agent| {
            let message =
                chat.meeting_thread(*agent, |agent| map.participant(endpoint, agent)?.parent)?;
            Some(ThreadId {
                host: endpoint,
                message,
            })
        })
        .collect();
    threads.into_iter().collect()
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

    /// A grant picked for another thread's workset is said in that
    /// thread, not the one in view; from a thread that meets the workset,
    /// there; a workset met in several threads and picked from elsewhere
    /// is the host's to place.
    #[test]
    fn a_grant_is_said_in_the_picked_thread() {
        let theirs = target(1, "acme/rho", &[2]);
        assert_eq!(theirs.said_in(Some(thread(1))), Some(thread(2)));
        assert_eq!(theirs.said_in(None), Some(thread(2)));
        let shared = target(1, "acme/rho", &[2, 3]);
        assert_eq!(shared.said_in(Some(thread(3))), Some(thread(3)));
        assert_eq!(shared.said_in(Some(thread(1))), None);
        assert_eq!(target(1, "acme/rho", &[]).said_in(Some(thread(1))), None);
    }

    /// A thread whose label binds a GitHub repository can be granted a
    /// lease on it before any push was refused, or any git of its workset
    /// reached it: at once, when one workset is met there alone; a thread
    /// with two worksets asks. What the host heard of the pair stands in
    /// its place, and a thread with no such label has none.
    #[test]
    fn a_label_bound_repo_is_a_target_before_any_refusal() {
        use rho_agent_hosts::Link;
        use rho_agent_types::{
            Address, AgentIdDomain, ChatEvent, ChatRecord, ChatSeq, ContentPart, EndpointId,
            LabelName, MessageId, RuntimeCatalogue, Voice,
        };
        use rho_agents_client::identity::{AgentIdentity, MirroredAgent};

        use crate::stream::MailEvent;

        let endpoint = EndpointId([7; 32]);
        let host = HostId(0);
        let agent = |n| AgentId::from_counter(n, &AgentIdDomain(0)).unwrap();
        let record = |seq: u64, event| ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq),
            event,
        };
        let id = |n| MessageId(ChatSeq(n));
        let posted = |seq: u64| {
            record(
                seq,
                ChatEvent::Posted {
                    parent: None,
                    retry_of: None,
                    thread_reply: None,
                    from: Address::User,
                    voice: Voice::Message,
                    content: vec![ContentPart::Text {
                        text: format!("thread {seq}"),
                    }],
                },
            )
        };
        let tide = LabelName::parse("tide").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut mail, _) = Mailbox::open(rho_db::client::open(dir.path()).unwrap()).unwrap();
        mail.streams(host, "lab", Some(endpoint), &Link::detached());
        mail.heard(MailEvent::Hello {
            host,
            endpoint,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        mail.heard(MailEvent::Records {
            host,
            records: vec![
                posted(1),
                posted(2),
                record(
                    3,
                    ChatEvent::Label {
                        name: tide.clone(),
                        binding: Some(LabelBinding::Repo("git@github.com:Acme/Tide.git".into())),
                    },
                ),
                record(
                    4,
                    ChatEvent::Tagged {
                        thread: id(1),
                        labels: vec![tide],
                    },
                ),
                record(
                    5,
                    ChatEvent::Joined {
                        thread: id(1),
                        agent: agent(1),
                    },
                ),
                record(
                    6,
                    ChatEvent::Joined {
                        thread: id(2),
                        agent: agent(2),
                    },
                ),
            ],
        });
        let mut map = AgentMap::default();
        map.attach_host(host, "lab".into());
        map.set_host_data(host, 0, endpoint, 3);
        let told = |n: u64| {
            let mut identity = AgentIdentity::for_test(agent(n), Default::default(), UnixMs(1));
            identity.entry.workset = workset(n as u8);
            MirroredAgent::new(host, identity)
        };
        map.told(vec![told(1), told(2)]);
        let at = |n| ThreadId {
            host: endpoint,
            message: id(n),
        };
        let tide = Repo::parse("acme/tide").unwrap();
        let mut pushes = MainPushes::default();

        let [bound] = &pushes.of_thread(&map, &mail, at(1))[..] else {
            panic!("one target");
        };
        assert_eq!(
            (bound.host, bound.workset, &bound.repo, &bound.threads[..]),
            (host, workset(1), &tide, &[at(1)][..])
        );
        assert_eq!((bound.refused_at, bound.lease_until), (None, None));
        assert_eq!(
            choose(Among::Thread(at(1), vec![bound.clone()])),
            Choice::Grant(bound.clone()),
            "granted at once, with no refusal"
        );
        assert_eq!(pushes.of_thread(&map, &mail, at(2)), [], "no label");

        // What the host heard of the pair stands in its place.
        pushes.heard(
            host,
            Some(protocol::MainPushes {
                repos: vec![WorksetRepo {
                    workset: workset(1),
                    repo: tide.clone(),
                    lease_until: None,
                    refused_at: Some(UnixMs(9)),
                }],
            }),
        );
        let [heard] = &pushes.of_thread(&map, &mail, at(1))[..] else {
            panic!("one target");
        };
        assert_eq!(heard.refused_at, Some(UnixMs(9)));

        // A second workset met in the thread: the user picks.
        mail.heard(MailEvent::Records {
            host,
            records: vec![record(
                7,
                ChatEvent::Joined {
                    thread: id(1),
                    agent: agent(3),
                },
            )],
        });
        map.told(vec![told(3)]);
        pushes.heard(host, None);
        let targets = pushes.of_thread(&map, &mail, at(1));
        let worksets: Vec<_> = targets.iter().map(|target| target.workset).collect();
        assert_eq!(worksets, [workset(1), workset(3)]);
        assert!(matches!(
            choose(Among::Thread(at(1), targets)),
            Choice::Ask { default: None, .. }
        ));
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
