//! Where under an agent an address points
//! ([SPEC-agent-address](../specs/SPEC-agent-address.md)).

use std::fmt;

use rho_agent_types::AgentId;
use rho_dealer::Addressed;

/// What of an agent an `agent:` address opens.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    /// `agent:<id>/term/<n>`: terminal `n` of the agent's workset.
    Terminal(u64),
    /// `agent:<id>/desktop/<name>`: a desktop the agent's workset runs.
    Desktop(String),
}

/// An agent and the part of it an address opens. The id is the host's,
/// unique across hosts, so the address carries no host.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgentAddress {
    pub agent: AgentId,
    pub part: Part,
}

impl AgentAddress {
    pub fn terminal(agent: AgentId, terminal: u64) -> Self {
        Self {
            agent,
            part: Part::Terminal(terminal),
        }
    }

    /// `None` for a name that would not read back: empty, or with `/`.
    pub fn desktop(agent: AgentId, name: String) -> Option<Self> {
        (!name.is_empty() && !name.contains('/')).then_some(Self {
            agent,
            part: Part::Desktop(name),
        })
    }
}

impl Addressed for AgentAddress {
    /// The kind a thread's participants are named by (`rho_chat::AgentRef`).
    const KIND: &'static str = "agent";

    fn rest(&self) -> String {
        let id = self.agent.encoded();
        match &self.part {
            Part::Terminal(terminal) => format!("{id}/term/{terminal}"),
            Part::Desktop(name) => format!("{id}/desktop/{name}"),
        }
    }

    fn from_rest(rest: &str) -> Option<Self> {
        let (id, part) = rest.split_once('/')?;
        let agent = AgentId::from_encoded(id).ok()?;
        let part = match part.split_once('/').unwrap_or((part, "")) {
            ("term", n) => Part::Terminal(n.parse().ok()?),
            ("desktop", name) => return Self::desktop(agent, name.to_owned()),
            _ => return None,
        };
        Some(Self { agent, part })
    }
}

impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Part::Terminal(terminal) => write!(f, "term {terminal}"),
            Part::Desktop(name) => write!(f, "desktop {name}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use rho_dealer::Address;

    use super::*;

    fn agent() -> AgentId {
        AgentId::from_counter(7, &rho_agent_types::AgentIdDomain(7)).unwrap()
    }

    #[test]
    fn every_part_reads_back() {
        let id = agent().encoded();
        for (address, rest) in [
            (AgentAddress::terminal(agent(), 3), format!("{id}/term/3")),
            (
                AgentAddress::desktop(agent(), "browser".into()).unwrap(),
                format!("{id}/desktop/browser"),
            ),
        ] {
            assert_eq!(address.address().key(), format!("agent:{rest}"));
            let read =
                AgentAddress::from_address(&Address::parse(&format!("agent:{rest}")).unwrap());
            assert_eq!(read, Some(address));
        }
    }

    #[test]
    fn a_part_needs_its_shape() {
        let id = agent().encoded();
        for rest in [
            format!("{id}/"),
            format!("{id}/term"),
            format!("{id}/term/x"),
            format!("{id}/term/1/2"),
            format!("{id}/shell"),
            format!("{id}/shell/1"),
            format!("{id}/desktop"),
            format!("{id}/desktop/"),
            format!("{id}/desktop/a/b"),
            format!("{id}/window/1"),
            "nobody/term/1".to_owned(),
            // The plain form names a thread's participant, and opens nothing.
            id.clone(),
            "eng-ht08".to_owned(),
        ] {
            assert_eq!(AgentAddress::from_rest(&rest), None, "{rest}");
        }
        assert_eq!(AgentAddress::desktop(agent(), "a/b".into()), None);
    }
}
