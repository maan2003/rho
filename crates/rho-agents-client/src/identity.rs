//! What an agent is, as a client makes it of the directory: the host
//! sends each agent's whole entry, and what a screen reads of it (its
//! name, its parent, where it works) is read from the entry here, so the
//! wire carries facts and never conclusions.

use rho_agent_types::{AgentId, ChatSeq, MessageId, Place, UnixMs, WorksetKind, props};

use crate::HostId;
use crate::protocol::transcript::RuntimeKind;
use crate::protocol::worksets::AgentEntry;

/// What an agent is: its directory entry and the kind of workset it is
/// in. Never what has happened to it.
#[derive(Clone, Debug, PartialEq, Eq, senax_encoder::Encode, senax_encoder::Decode)]
pub struct AgentIdentity {
    pub entry: AgentEntry,
    pub kind: WorksetKind,
}

impl AgentIdentity {
    pub fn agent_id(&self) -> AgentId {
        self.entry.agent
    }

    fn prop(&self, key: &str) -> Option<&str> {
        self.entry
            .spec
            .props
            .get(key)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }

    /// The agent's name for a reader: what Python named it, else the title
    /// generated for it.
    pub fn name(&self) -> Option<&str> {
        self.prop(props::NAME).or_else(|| self.prop(props::TITLE))
    }

    /// The agent this one answers to. A parent that does not parse is
    /// none: the prop is Python's to write, and the GUI does not trust it.
    pub fn parent(&self) -> Option<AgentId> {
        AgentId::from_encoded(self.prop(props::PARENT)?).ok()
    }

    /// The chat message the agent was started from, when policy kept it as
    /// `origin`: the thread it works in, and the first thing it read.
    pub fn origin(&self) -> Option<MessageId> {
        brief_origin(&self.entry.spec)
    }

    /// The repository its workset was made on, as the user named it, when
    /// it was cloned from one.
    pub fn repository(&self) -> Option<&str> {
        self.prop(props::REPO)
    }

    /// Whether the user manages the agent: one no other agent made.
    pub fn user_facing(&self) -> bool {
        self.parent().is_none()
    }

    /// The prefix of the agent's label: `adv` for an advisor, `eng` for
    /// everything else.
    pub fn handle_prefix(&self) -> &'static str {
        match self.prop(PRESET) {
            Some("advisor") => "adv",
            _ => "eng",
        }
    }

    pub fn is_advisor(&self) -> bool {
        self.handle_prefix() == "adv"
    }

    /// Where the agent works: its `cwd` prop, else where its workset
    /// starts. An isolated workset is reached by its id; a host one is the
    /// host's own directory.
    pub fn place(&self) -> Place {
        let start = match &self.kind {
            WorksetKind::Isolated => camino::Utf8Path::new("/src"),
            WorksetKind::Host { cwd } => cwd.as_path(),
        };
        let cwd = rho_agent_types::agent_cwd(&self.entry.spec.props).unwrap_or(start);
        Place {
            cwd: cwd.to_owned(),
            workset: match self.kind {
                WorksetKind::Isolated => Some(self.entry.workset),
                WorksetKind::Host { .. } => None,
            },
        }
    }

    pub fn runtime(&self) -> RuntimeKind {
        self.entry.spec.runtime
    }
}

impl AgentIdentity {
    /// An agent of an isolated workset with these props, on the default
    /// runtime: what a test of the directory starts from.
    pub fn for_test(agent: AgentId, props: rho_agent_types::Props, created_at: UnixMs) -> Self {
        Self {
            entry: AgentEntry {
                agent,
                workset: rho_agent_types::WorksetId([0x01, 0x23, 0x45, 0x67, 0x89, 0xab]),
                spec: crate::protocol::worksets::SpecView {
                    runtime: RuntimeKind::Rho,
                    model: "sol".into(),
                    effort: "medium".into(),
                    props,
                },
                created_at,
            },
            kind: WorksetKind::Isolated,
        }
    }
}

/// The prop that names the preset an agent was made from; the label's
/// prefix reads it.
pub const PRESET: &str = "preset";

/// One agent as the client holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirroredAgent {
    pub host: HostId,
    pub identity: AgentIdentity,
}

impl MirroredAgent {
    /// An agent the directory named.
    pub fn new(host: HostId, identity: AgentIdentity) -> Self {
        Self { host, identity }
    }

    pub fn agent_id(&self) -> AgentId {
        self.identity.agent_id()
    }

    /// The agent's name for a reader.
    pub fn title(&self) -> Option<&str> {
        self.identity.name()
    }
}

fn brief_origin(spec: &crate::protocol::worksets::SpecView) -> Option<MessageId> {
    let id = spec
        .props
        .get(props::ORIGIN)?
        .trim()
        .strip_prefix("chat:")?;
    Some(MessageId(ChatSeq(id.parse().ok()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &rho_agent_types::AgentIdDomain(0)).expect("an agent id")
    }

    fn me() -> AgentId {
        agent(1)
    }

    #[test]
    fn identity_reads_the_props_the_gui_gives_meaning() {
        let parent = agent(7);
        let mut entry = AgentEntry {
            agent: me(),
            workset: "0123456789ab".parse().unwrap(),
            spec: crate::protocol::worksets::SpecView {
                runtime: RuntimeKind::Rho,
                model: "sol".into(),
                effort: "medium".into(),
                props: Default::default(),
            },
            created_at: UnixMs(1),
        };
        let identity = |entry: &AgentEntry, kind| AgentIdentity {
            entry: entry.clone(),
            kind,
        };
        let bare = identity(&entry, WorksetKind::Isolated);
        assert_eq!(bare.name(), None);
        assert!(bare.user_facing(), "no agent made it");
        assert_eq!(bare.handle_prefix(), "eng");
        assert_eq!(bare.place().cwd, "/src");
        assert_eq!(bare.place().workset, Some(entry.workset));

        for (key, value) in [
            (props::TITLE, "a title"),
            (props::NAME, " "),
            (props::PARENT, &parent.encoded()),
            (props::CWD, "/src/rho"),
            (PRESET, "advisor"),
        ] {
            entry.spec.props.insert(key.into(), value.into());
        }
        let full = identity(
            &entry,
            WorksetKind::Host {
                cwd: "/home/me".into(),
            },
        );
        assert_eq!(full.name(), Some("a title"), "a blank name is no name");
        assert_eq!(full.parent(), Some(parent));
        assert!(!full.user_facing(), "another agent made it");
        assert_eq!(full.handle_prefix(), "adv");
        assert_eq!(full.place().cwd, "/src/rho");
        assert_eq!(full.place().workset, None, "a host workset is the host");
        entry
            .spec
            .props
            .insert(props::PARENT.into(), "not an id".into());
        assert_eq!(identity(&entry, WorksetKind::Isolated).parent(), None);
    }
}
