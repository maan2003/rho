//! What an agent's work is called, read from the directory of agents and
//! the mail together (`agents.An agent is labour, not a colleague`): the
//! project and subject of the thread it works for. The agents directory
//! is [`rho_agents_client`]'s; the threads are the mail's.

use rho_agent_types::{AgentId, EndpointId};
use rho_agents_client::AgentMap;
use rho_agents_client::work_name::WorkName;

use crate::{HostChat, ThreadId};

/// The mail as work naming reads it, whichever holds it.
pub trait Mail {
    /// The log of the host with that identity, once it is held.
    fn chat(&self, host: EndpointId) -> Option<&HostChat>;
    /// A project's address as the window shows it, from its root: its
    /// name, with the host's when another host has a project of that name.
    fn project_address(&self, root: ThreadId) -> Option<String>;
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
        let brief = self.mail.chat(self.endpoint(agent)?)?.message(origin)?.text();
        (!brief.trim().is_empty()).then_some(brief)
    }
}
