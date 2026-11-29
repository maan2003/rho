//! What each agent's runtime was last heard doing. It changes on every
//! step an agent takes, so it is kept apart from the directory
//! ([`crate::AgentMap`]): what reads only the directory does not wake for
//! it.

use std::collections::BTreeMap;

use rho_agent_types::AgentId;

use crate::protocol::transcript::RuntimeState;

/// What an agent's host last said it is doing, and since when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
    pub state: RuntimeState,
    /// When it started doing it, on the host's clock.
    pub since: rho_agent_types::UnixMs,
}

/// What each agent's host last said it is doing; nothing for an agent its
/// host has said nothing of.
#[derive(Default)]
pub struct Runtimes {
    heard: BTreeMap<AgentId, Heard>,
}

impl Runtimes {
    pub fn get(&self, agent: AgentId) -> Option<&Heard> {
        self.heard.get(&agent)
    }

    pub fn set(&mut self, agent: AgentId, heard: Heard) {
        self.heard.insert(agent, heard);
    }

    /// The agents are gone, and what was heard of them with them.
    pub fn forget(&mut self, agents: impl IntoIterator<Item = AgentId>) {
        for agent in agents {
            self.heard.remove(&agent);
        }
    }
}
