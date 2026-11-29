//! What an agent's work is called, read from the directory of agents and
//! the mail together (`agents.An agent is labour, not a colleague`): the
//! project and subject of the thread it works for. The agents directory
//! is [`rho_agents_client`]'s; the threads are the mail's. Here too is
//! which agent or workset a command about agents means on the screen in
//! view ([`Here`]), and how a prompt offers each.

use rho_agent_types::{Address as Party, AgentId, EndpointId, Message};
use rho_agents_client::AgentMap;
use rho_agents_client::address::{AgentAddress, Scope, ScopeAddress as _};
use rho_agents_client::work_name::WorkName;
use rho_dealer::{Address, Addressed as _};

use crate::{HostChat, ThreadId};

/// The mail as work naming reads it, whichever holds it.
pub trait Mail {
    /// The log of the host with that identity, once it is held.
    fn chat(&self, host: EndpointId) -> Option<&HostChat>;
    /// A project's address as the window shows it, from its root: its
    /// name, with the host's when another host has a project of that name.
    fn project_address(&self, root: ThreadId) -> Option<String>;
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

/// The step that wrote a message the screen shows: what `open transcript`
/// opens.
#[derive(Clone)]
pub struct Written {
    pub agent: AgentId,
    pub mail: Message,
    /// The message is the one under the point, where `enter` opens it too.
    pub under_point: bool,
}

/// What the screen in view is about, for the commands.
#[derive(Clone)]
pub struct Here {
    /// The agents a steering command means.
    pub steer: Target,
    /// The worksets a command about the work means, each by the agent its
    /// new tools start under.
    pub work: Target,
    pub written: Option<Written>,
}

/// What the screen in view is about, read from the agents the screen
/// names: a transcript's, the owner of a tool, or, in a thread, the
/// draft's worker, the writer of the message under the point, or the
/// thread's members. `leads` maps an agent to its workset's lead.
pub fn read_here(
    scope: Option<(Scope, Vec<AgentId>)>,
    tool_owner: Option<AgentId>,
    draft: Option<Draft>,
    written: Option<Written>,
    members: Vec<AgentId>,
    lead: impl Fn(AgentId) -> AgentId,
) -> Here {
    if let Some((scope, agents)) = scope {
        let work = match scope {
            Scope::Agent(agent) => Target::One(agent),
            Scope::Workset(_) => Target::of(agents.first().copied().into_iter().collect()),
        };
        return Here {
            steer: Target::of(agents),
            work,
            written: None,
        };
    }
    if let Some(agent) = tool_owner {
        return Here {
            steer: Target::One(agent),
            work: Target::One(agent),
            written: None,
        };
    }
    let steer = match (draft, &written) {
        (
            Some(Draft {
                worker: Some(agent),
            }),
            _,
        ) => Target::One(agent),
        (Some(Draft { worker: None }), _) => Target::of(members),
        (_, Some(written)) if written.under_point => Target::One(written.agent),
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
    };
    Here {
        steer,
        work,
        written,
    }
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

    /// Another agent works in the agent's workset.
    fn shares_workset(&self, agent: AgentId) -> bool {
        self.agents
            .agent_workset(agent)
            .is_some_and(|workset| self.agents.workset_agents(workset).len() > 1)
    }

    /// The project whose standing agent leads the agent's workset.
    pub fn standing_project(&self, agent: AgentId) -> Option<ThreadId> {
        let lead = self.agents.workset_lead(agent).unwrap_or(agent);
        let host = self.endpoint(lead)?;
        let root = self.mail.chat(host)?.standing_for(lead)?;
        Some(ThreadId {
            host,
            message: root,
        })
    }

    /// What the agent's work is called: the project and subject of the
    /// thread it works for, or of its workset's lead when it joined none,
    /// as a child does.
    pub fn name(&self, agent: AgentId) -> WorkName {
        let code = self.agents.agent_code(agent);
        let shared = self.shares_workset(agent);
        if let Some(root) = self.standing_project(agent) {
            return WorkName {
                project: self.mail.project_address(root),
                subject: None,
                code,
                shared,
                standing: true,
            };
        }
        let thread = self.agent_thread(agent).or_else(|| {
            self.agents
                .workset_lead(agent)
                .filter(|lead| *lead != agent)
                .and_then(|lead| self.agent_thread(lead))
        });
        let (project, subject) = thread
            .and_then(|thread| {
                let chat = self.mail.chat(thread.host)?;
                let root = chat.root_of(thread.message);
                let project = self.mail.project_address(ThreadId {
                    host: thread.host,
                    message: root,
                });
                // A project's own root is not a piece of work's thread.
                let subject = (thread.message != root)
                    .then(|| chat.name(thread.message))
                    .flatten()
                    .filter(|subject| !subject.trim().is_empty());
                Some((project, subject))
            })
            .unwrap_or_default();
        WorkName {
            project,
            subject,
            code,
            shared,
            standing: false,
        }
    }

    /// The agent's brief: the message it was made from.
    pub fn brief(&self, agent: AgentId) -> Option<String> {
        let origin = self.agents.mirrored(agent)?.identity.origin()?;
        let brief = self
            .mail
            .chat(self.endpoint(agent)?)?
            .message(origin)?
            .text();
        (!brief.trim().is_empty()).then_some(brief)
    }

    /// What the screen in view (`shown`) is about, with the point on
    /// `point`: a transcript's agents, a tool's owner, or in a thread, the
    /// writer of the message under the point or the thread's members. On
    /// another screen, such as the desk, the point's thread says who, and
    /// its newest message an agent wrote is what `open transcript` opens.
    pub fn here(&self, shown: &Address, point: Option<&Address>) -> Here {
        let known = |agent: &AgentId| self.agents.mirrored(*agent).is_some();
        let scope = Scope::from_address(shown)
            .and_then(|scope| Some((scope, self.agents.scope_agents(scope)?.1)));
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
        let written = match (in_view, pointed) {
            (Some(_), Some(message)) => self.written(message, true),
            (None, Some(card)) => self.written(card, false),
            _ => None,
        };
        read_here(scope, tool_owner, None, written, members, |agent| {
            self.agents.workset_lead(agent).unwrap_or(agent)
        })
    }

    /// The agent that wrote the message `at` (`under_point`), or else the
    /// newest message an agent wrote in the thread `at`.
    fn written(&self, at: ThreadId, under_point: bool) -> Option<Written> {
        let chat = self.mail.chat(at.host)?;
        let author = |mail: &Message| match mail.from {
            Party::Agent(agent) | Party::System { agent, .. } => Some(agent),
            _ => None,
        };
        let mail = match under_point {
            true => chat.message(at.message)?,
            false => std::iter::once(at.message)
                .chain(chat.children(Some(at.message)).iter().copied())
                .filter_map(|id| chat.message(id))
                .filter(|mail| author(mail).is_some() && !chat.agent_only(mail.id))
                .max_by_key(|mail| mail.version().0)?,
        };
        let agent = author(mail).filter(|agent| self.agents.mirrored(*agent).is_some())?;
        Some(Written {
            agent,
            mail: mail.clone(),
            under_point,
        })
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

    /// An agent as a prompt offers it: its label, and where and how it is.
    pub fn agent_choice(&self, agent: AgentId) -> Choice {
        let mut about = vec![self.host_name(agent)];
        about.extend(
            self.agents
                .agent_spec(agent)
                .map(|spec| spec.runtime_label()),
        );
        about.extend(
            self.agents
                .agent_facts(agent)
                .runtime
                .map(|heard| heard.state.activity().word().to_owned()),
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
            .map_or(1, |workset| self.agents.workset_agents(workset).len());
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
    use rho_agent_types::{AgentIdDomain, ChatSeq, MessageId, Revision, UnixMs};

    use super::*;

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &AgentIdDomain(3)).unwrap()
    }

    fn written(agent: AgentId, under_point: bool) -> Written {
        Written {
            agent,
            mail: Message {
                id: MessageId(ChatSeq(4)),
                at: UnixMs(1),
                parent: None,
                retry_of: None,
                thread_reply: None,
                from: Party::Agent(agent),
                voice: rho_agent_types::Voice::Message,
                content: Vec::new(),
                revision: Revision::Original,
            },
            under_point,
        }
    }

    /// A transcript of a whole workset steers one of its agents only when
    /// there is one; its tools are the workset's, by its lead.
    #[test]
    fn a_workset_transcript_steers_its_one_agent_or_asks() {
        let (lead, helper) = (agent(1), agent(2));
        let workset = "0123456789ab".parse().unwrap();
        let here = |scope, agents| {
            read_here(
                Some((scope, agents)),
                None,
                None,
                None,
                Vec::new(),
                |agent| agent,
            )
        };
        let alone = here(Scope::Workset(workset), vec![lead]);
        assert_eq!(alone.steer, Target::One(lead));
        assert_eq!(alone.work, Target::One(lead));
        let shared = here(Scope::Workset(workset), vec![lead, helper]);
        assert_eq!(shared.steer, Target::Among(vec![lead, helper]));
        assert_eq!(
            shared.work,
            Target::One(lead),
            "one workset, however many agents"
        );
        let narrowed = here(Scope::Agent(helper), vec![helper]);
        assert_eq!(narrowed.steer, Target::One(helper));
        assert_eq!(narrowed.work, Target::One(helper));
    }

    /// In a thread, the message under the point names its writer; a draft
    /// names its worker; otherwise the thread's members, asked among when
    /// there are several. Elsewhere nothing is in view and commands ask.
    #[test]
    fn a_thread_names_the_agent_from_the_point_outwards() {
        let (lead, helper, other) = (agent(1), agent(2), agent(3));
        let leads = move |agent| if agent == helper { lead } else { agent };
        let thread = |draft: Option<Draft>, written, members| {
            read_here(None, None, draft, written, members, leads)
        };
        let point_on_helper = thread(None, Some(written(helper, true)), vec![lead, helper]);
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
            Some(written(helper, false)),
            vec![lead, other],
        );
        assert_eq!(worker.steer, Target::One(other));

        // The desk names a card's newest writer for `open transcript`
        // without pinning a steering target on it.
        let desk = thread(None, Some(written(helper, false)), vec![lead, other]);
        assert_eq!(desk.steer, Target::Among(vec![lead, other]));

        let nowhere = read_here(None, None, None, None, Vec::new(), leads);
        assert_eq!(nowhere.steer, Target::Anything);
        assert_eq!(nowhere.work, Target::Anything);

        let tool = read_here(None, Some(helper), None, None, Vec::new(), leads);
        assert_eq!(tool.steer, Target::One(helper));
        assert_eq!(
            tool.work,
            Target::One(helper),
            "a tool screen's new tools start beside it"
        );
    }
}
