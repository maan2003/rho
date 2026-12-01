//! What an agent's work is called, read from the directory of agents and
//! the mail together (`agents.An agent is labour, not a colleague`): the
//! primary label and subject of the thread it works for, or the swarm
//! label its standing agent is bound to. The agents directory
//! is [`rho_agents_client`]'s; the threads are the mail's. Here too is
//! which agent or workset a command about agents means on the screen in
//! view ([`Here`]), and how a prompt offers each.

use rho_agent_types::{Address as Party, AgentId, EndpointId, LabelName};
use rho_agents_client::AgentMap;
use rho_agents_client::address::AgentAddress;
use rho_agents_client::work_name::WorkName;
use rho_dealer::{Address, Addressed as _};

use crate::{HostChat, ThreadId};

/// The mail as work naming reads it, whichever holds it.
pub trait Mail {
    /// The log of the host with that identity, once it is held.
    fn chat(&self, host: EndpointId) -> Option<&HostChat>;
    /// A label of the host's as the window shows it: its name, with the
    /// host's when another host has a label of that name.
    fn label_shown(&self, host: EndpointId, label: &LabelName) -> String;
}

/// The point is in a thread's draft, which names the agent that works on
/// it, if one does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Draft {
    pub worker: Option<AgentId>,
}

/// What a command may mean, as the screen in view says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// One, unambiguously: the command acts on it.
    One(AgentId),
    /// Several the screen is about: the command asks among them.
    Among(Vec<AgentId>),
    /// The screen says nothing: the command asks among all.
    Anything,
    /// The screen is a `🔒` local thread, which no host holds: no command
    /// about agents acts from it.
    Sealed,
}

impl Target {
    pub fn of(mut agents: Vec<AgentId>) -> Self {
        agents.dedup();
        match agents.as_slice() {
            [] => Self::Anything,
            [agent] => Self::One(*agent),
            _ => Self::Among(agents),
        }
    }
}

/// What the screen in view is about, for the commands.
#[derive(Clone)]
pub struct Here {
    /// The agents a steering command means.
    pub steer: Target,
    /// The worksets a command about the work means, each by the agent its
    /// new tools start under.
    pub work: Target,
}

/// What the screen in view is about, read from the agents the screen
/// names: the owner of a tool, or, in a thread, the draft's worker, the
/// writer of the message under the point, or the thread's members.
/// `leads` maps an agent to its workset's lead.
pub fn read_here(
    tool_owner: Option<AgentId>,
    draft: Option<Draft>,
    writer: Option<AgentId>,
    members: Vec<AgentId>,
    lead: impl Fn(AgentId) -> AgentId,
) -> Here {
    if let Some(agent) = tool_owner {
        return Here {
            steer: Target::One(agent),
            work: Target::One(agent),
        };
    }
    let steer = match (draft, writer) {
        (
            Some(Draft {
                worker: Some(agent),
            }),
            _,
        ) => Target::One(agent),
        (Some(Draft { worker: None }), _) => Target::of(members),
        (_, Some(writer)) => Target::One(writer),
        _ => Target::of(members),
    };
    let work = match &steer {
        Target::One(agent) => Target::One(lead(*agent)),
        Target::Among(agents) => {
            let mut leads = Vec::new();
            for agent in agents {
                let lead = lead(*agent);
                if !leads.contains(&lead) {
                    leads.push(lead);
                }
            }
            Target::of(leads)
        }
        Target::Anything => Target::Anything,
        Target::Sealed => Target::Sealed,
    };
    Here { steer, work }
}

/// An agent or a workset as a prompt offers it: what it is called, and
/// quietly where and how it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub about: String,
}

/// The agents and the mail, read together.
pub struct Work<'a, M: ?Sized> {
    pub agents: &'a AgentMap,
    pub mail: &'a M,
}

impl<M: Mail + ?Sized> Work<'_, M> {
    /// The identity of the host the agent is on.
    pub fn endpoint(&self, agent: AgentId) -> Option<EndpointId> {
        self.agents.host_endpoint(self.agents.mirrored(agent)?.host)
    }

    /// The thread the agent's work is for: the first it joined, or the
    /// thread of the message it was made from.
    pub fn agent_thread(&self, agent: AgentId) -> Option<ThreadId> {
        let mirrored = self.agents.mirrored(agent)?;
        let host = self.endpoint(agent)?;
        let chat = self.mail.chat(host)?;
        let message = chat.agent_thread(agent).or_else(|| {
            mirrored
                .identity
                .origin()
                .map(|origin| chat.thread_of(origin))
        })?;
        Some(ThreadId { host, message })
    }

    /// The thread the agent's workset started from: its lead's, or the
    /// agent's own while the directory does not know the lead. The
    /// workset's live tools are attached there (`agents.Workset`).
    pub fn workset_thread(&self, agent: AgentId) -> Option<ThreadId> {
        let lead = self.agents.workset_lead(agent).unwrap_or(agent);
        self.agent_thread(lead)
    }

    /// Another agent works in the agent's workset.
    fn shares_workset(&self, agent: AgentId) -> bool {
        self.agents
            .agent_workset(agent)
            .is_some_and(|workset| self.agents.workset_agent_count(workset) > 1)
    }

    /// The swarm label whose standing agent leads the agent's workset, as
    /// the window shows it.
    pub fn swarm_label(&self, agent: AgentId) -> Option<String> {
        let lead = self.agents.workset_lead(agent).unwrap_or(agent);
        let host = self.endpoint(lead)?;
        let label = self.mail.chat(host)?.swarm_of(lead)?;
        Some(self.mail.label_shown(host, label))
    }

    /// What the agent's work is called: the primary label and subject of
    /// the thread it works for, or of its workset's lead when it joined
    /// none, as a child does; the swarm label alone for a swarm's
    /// standing agent, which works on every thread put under it.
    pub fn name(&self, agent: AgentId) -> WorkName {
        let code = self.agents.agent_code(agent);
        let shared = self.shares_workset(agent);
        if let Some(label) = self.swarm_label(agent) {
            return WorkName {
                label: Some(label),
                subject: None,
                code,
                shared,
                swarm: true,
            };
        }
        let thread = self.agent_thread(agent).or_else(|| {
            self.agents
                .workset_lead(agent)
                .filter(|lead| *lead != agent)
                .and_then(|lead| self.agent_thread(lead))
        });
        let (label, subject) = thread
            .and_then(|thread| {
                let chat = self.mail.chat(thread.host)?;
                let label = chat
                    .labels_of(thread.message)
                    .first()
                    .map(|label| self.mail.label_shown(thread.host, label));
                let subject = chat
                    .name(thread.message)
                    .filter(|subject| !subject.trim().is_empty());
                Some((label, subject))
            })
            .unwrap_or_default();
        WorkName {
            label,
            subject,
            code,
            shared,
            swarm: false,
        }
    }

    /// What the screen in view (`shown`) is about, with the point on
    /// `point`: a tool's owner, or in a thread, the writer of the message
    /// under the point or the thread's members. On another screen, such as
    /// the desk, the point's thread says who.
    pub fn here(&self, shown: &Address, point: Option<&Address>) -> Here {
        if crate::LocalThreadId::from_address(shown).is_some() {
            return Here {
                steer: Target::Sealed,
                work: Target::Sealed,
            };
        }
        let known = |agent: &AgentId| self.agents.mirrored(*agent).is_some();
        let tool_owner = AgentAddress::from_address(shown)
            .map(|at| at.agent)
            .filter(known);
        let in_view = ThreadId::from_address(shown);
        let pointed = point.and_then(ThreadId::from_address);
        let thread = in_view.or(pointed);
        let members = thread
            .and_then(|thread| {
                Some(
                    self.mail
                        .chat(thread.host)?
                        .members_under(Some(thread.message)),
                )
            })
            .unwrap_or_default()
            .into_iter()
            .filter(known)
            .collect();
        // In a thread, the point is on one of its messages.
        let writer = in_view
            .and(pointed)
            .and_then(|message| self.writer(message));
        read_here(tool_owner, None, writer, members, |agent| {
            self.agents.workset_lead(agent).unwrap_or(agent)
        })
    }

    /// The agent that wrote the message `at`, or that rho spoke for.
    fn writer(&self, at: ThreadId) -> Option<AgentId> {
        let mail = self.mail.chat(at.host)?.message(at.message)?;
        let agent = match mail.from {
            Party::Agent(agent) | Party::System { agent, .. } => agent,
            _ => return None,
        };
        self.agents.mirrored(agent).is_some().then_some(agent)
    }

    /// Every agent, the most recently active first.
    pub fn every_agent(&self) -> Vec<AgentId> {
        let mut agents: Vec<_> = self.agents.known_agents().copied().collect();
        agents.sort_by_key(|agent| {
            std::cmp::Reverse(self.agents.agent_last_active(*agent).map_or(0, |at| at.0))
        });
        agents
    }

    /// Every workset by its lead, the most recently active first.
    pub fn every_workset(&self) -> Vec<AgentId> {
        let mut leads = Vec::new();
        for agent in self.every_agent() {
            if let Some(lead) = self.agents.workset_lead(agent)
                && !leads.contains(&lead)
            {
                leads.push(lead);
            }
        }
        leads
    }

    /// The host the agent is on, as the user calls it.
    pub fn host_name(&self, agent: AgentId) -> String {
        self.agents
            .host_of_agent(agent)
            .map(|host| self.agents.host_name(host).to_owned())
            .unwrap_or_default()
    }

    /// An agent as a prompt offers it: its label, and where and what it
    /// runs on.
    pub fn agent_choice(&self, agent: AgentId) -> Choice {
        let mut about = vec![self.host_name(agent)];
        about.extend(
            self.agents
                .agent_spec(agent)
                .map(|spec| spec.runtime_label()),
        );
        Choice {
            label: self.name(agent).agent(),
            about: about.join(" · "),
        }
    }

    /// A workset as a prompt offers it, by its lead: where it works, and
    /// how many agents work in it.
    pub fn workset_choice(&self, lead: AgentId) -> Choice {
        let mut about = vec![self.host_name(lead)];
        about.extend(
            self.agents
                .working_directory(lead)
                .map(|directory| directory.to_string()),
        );
        let agents = self
            .agents
            .agent_workset(lead)
            .map_or(1, |workset| self.agents.workset_agent_count(workset));
        if agents > 1 {
            about.push(format!("{agents} agents"));
        }
        Choice {
            label: self.name(lead).work(),
            about: about.join(" · "),
        }
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::AgentIdDomain;

    use super::*;

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &AgentIdDomain(3)).unwrap()
    }

    /// A `🔒` local thread is sealed: no command about agents means anyone
    /// from it, not even after asking.
    #[test]
    fn a_local_thread_means_no_agent() {
        struct NoMail;
        impl Mail for NoMail {
            fn chat(&self, _: EndpointId) -> Option<&HostChat> {
                None
            }
            fn label_shown(&self, _: EndpointId, label: &LabelName) -> String {
                label.to_string()
            }
        }
        let agents = AgentMap::default();
        let work = Work {
            agents: &agents,
            mail: &NoMail,
        };
        let local = Address::parse("note:0123456789abcdef0123456789abcdef").unwrap();
        assert!(crate::LocalThreadId::from_address(&local).is_some());
        let here = work.here(&local, None);
        assert_eq!((here.steer, here.work), (Target::Sealed, Target::Sealed));
        let desk = work.here(&Address::new("desk", ""), None);
        assert_eq!(desk.steer, Target::Anything);
    }

    /// In a thread, the message under the point names its writer; a draft
    /// names its worker; otherwise the thread's members, asked among when
    /// there are several. Elsewhere nothing is in view and commands ask.
    #[test]
    fn a_thread_names_the_agent_from_the_point_outwards() {
        let (lead, helper, other) = (agent(1), agent(2), agent(3));
        let leads = move |agent| if agent == helper { lead } else { agent };
        let thread =
            |draft: Option<Draft>, writer, members| read_here(None, draft, writer, members, leads);
        let point_on_helper = thread(None, Some(helper), vec![lead, helper]);
        assert_eq!(point_on_helper.steer, Target::One(helper));
        assert_eq!(
            point_on_helper.work,
            Target::One(lead),
            "the helper's workset is its lead's"
        );

        let draft = thread(Some(Draft { worker: None }), None, vec![lead, other]);
        assert_eq!(draft.steer, Target::Among(vec![lead, other]));
        assert_eq!(draft.work, Target::Among(vec![lead, other]));

        let shared_workset = thread(None, None, vec![lead, helper]);
        assert_eq!(shared_workset.steer, Target::Among(vec![lead, helper]));
        assert_eq!(
            shared_workset.work,
            Target::One(lead),
            "two agents of one workset leave no doubt which workset"
        );

        let worker = thread(
            Some(Draft {
                worker: Some(other),
            }),
            Some(helper),
            vec![lead, other],
        );
        assert_eq!(worker.steer, Target::One(other));

        let nowhere = read_here(None, None, None, Vec::new(), leads);
        assert_eq!(nowhere.steer, Target::Anything);
        assert_eq!(nowhere.work, Target::Anything);

        let tool = read_here(Some(helper), None, None, Vec::new(), leads);
        assert_eq!(tool.steer, Target::One(helper));
        assert_eq!(
            tool.work,
            Target::One(helper),
            "a tool screen's new tools start beside it"
        );
    }
}
