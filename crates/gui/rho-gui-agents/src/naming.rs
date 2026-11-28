//! What the work is called and what its mail said, read from the
//! directory and the mail together ([`rho_chat::work`]). The chat system
//! owns the mail and publishes it; until it has, nothing is named but by
//! its code.

use rho_agent_types::{AgentId, EndpointId, MessageId};
use rho_agents_client::AgentMap;
use rho_agents_client::work_name::WorkName;
use rho_chat::mailbox::Mailbox;
use rho_chat::work::{Mail, Work};
use rho_chat::{HostChat, ThreadId};

/// The directory and, once the chat system has published it, the mail.
pub struct Names<'a> {
    pub map: &'a AgentMap,
    pub mail: Option<&'a Mailbox>,
}

/// The mail before the chat system has published it: no host's log.
struct Unread;

impl Mail for Unread {
    fn chat(&self, _: EndpointId) -> Option<&HostChat> {
        None
    }

    fn project_address(&self, _: ThreadId) -> Option<String> {
        None
    }
}

impl Names<'_> {
    /// The agents and the mail, read together ([`rho_chat::work`]).
    pub fn work(&self) -> Work<'_, dyn Mail + '_> {
        Work {
            agents: self.map,
            mail: match self.mail {
                Some(mail) => mail,
                None => &Unread,
            },
        }
    }

    /// The identity of the host the agent is on.
    pub fn endpoint(&self, agent: AgentId) -> Option<EndpointId> {
        self.work().endpoint(agent)
    }

    /// The thread the agent's work is for.
    pub fn agent_thread(&self, agent: AgentId) -> Option<ThreadId> {
        self.work().agent_thread(agent)
    }

    /// What the agent's work is called.
    pub fn work_name(&self, agent: AgentId) -> WorkName {
        self.work().name(agent)
    }

    /// The lead's brief: the message it was made from.
    pub fn brief(&self, lead: AgentId) -> Option<String> {
        self.work().brief(lead)
    }

    /// The host the agent is on, as the user calls it.
    pub fn host_name(&self, agent: AgentId) -> String {
        self.work().host_name(agent)
    }

    /// Who wrote a message the agent was handed, and when: `you · 12:22`.
    pub fn delivery(&self, agent: AgentId, message: MessageId) -> Option<String> {
        let mail = self.mail?.chat(self.endpoint(agent)?)?.message(message)?;
        let who = match mail.from {
            rho_agent_types::Address::User => "you".to_owned(),
            rho_agent_types::Address::Agent(from) => self.map.agent_display_label(from),
            rho_agent_types::Address::System { .. } | rho_agent_types::Address::StartFailed => {
                "the project".to_owned()
            }
        };
        Some(format!("{who} · {}", crate::clock(mail.at)))
    }
}
