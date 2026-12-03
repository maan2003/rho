//! Mail: a forest of messages per host.
//!
//! [`protocol`] is what a client and a host say about the mail and
//! [`markdown`] how a message's words read; the host uses them alone. With the
//! `client` feature the crate is also the mail as a client holds it: each
//! host's log folded into its forest ([`fold`]), the disk copy a client starts
//! from ([`cache`]), what the user is writing ([`draft`]) and wrote that no
//! host has taken yet ([`outbox`]), the session that carries a host's log in
//! ([`stream`]), what the window calls each label ([`names`]), what an
//! agent's work is called ([`work`]), what the mail claims of the user's
//! attention ([`cards`]), and what the hosts say of main pushes, read against
//! the threads ([`main_pushes`]).
//! Nothing here draws.

pub mod markdown;
pub mod protocol;

#[cfg(feature = "client")]
pub mod cache;
#[cfg(feature = "client")]
pub mod cards;
#[cfg(feature = "client")]
pub mod draft;
#[cfg(feature = "client")]
pub mod fold;
#[cfg(feature = "client")]
pub mod mailbox;
#[cfg(feature = "client")]
pub mod main_pushes;
#[cfg(feature = "client")]
pub mod names;
#[cfg(feature = "client")]
pub mod outbox;
#[cfg(all(test, feature = "client"))]
mod random_log;
#[cfg(feature = "client")]
mod reading;
#[cfg(feature = "client")]
pub mod stream;
#[cfg(feature = "client")]
pub mod voices;
#[cfg(feature = "client")]
pub mod work;

#[cfg(feature = "client")]
pub use fold::{HostChat, Thread, ThreadCanvas, Told};

/// An agent as an address, `agent:<encoded id>`: what a thread's
/// participants are named by, and what the agents system opens. The id
/// is the host's, unique across hosts, so the address carries no host.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AgentRef(pub rho_agent_types::AgentId);

/// A thread this device is writing that no host has yet
/// (`product/chat.md`, `flow Start a thread`): a new thread, or a tangent
/// forked under a message, from its first keystroke until its host gives
/// it a thread. Its text form is `unsent:<id>`; the id is minted once, at
/// random, and is the outbox's client id once it is sent, so a resend is
/// logged once. Unsent threads stay on the device where they were
/// written.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnsentId(pub u64);

#[cfg(feature = "client")]
impl rho_dealer::Addressed for UnsentId {
    const KIND: &'static str = "unsent";

    fn rest(&self) -> String {
        self.0.to_string()
    }

    fn from_rest(rest: &str) -> Option<Self> {
        let id: u64 = rest.parse().ok()?;
        (id.to_string() == rest).then_some(Self(id))
    }
}

#[cfg(feature = "client")]
pub use rho_local::LocalThreadId;

/// A thread wherever it is: the log of the host that keeps it, named by
/// that host's iroh identity, which is the same on every device, and the
/// message the thread hangs under. Its text form,
/// `thread:<endpoint>/<id>`, is what addresses and the user's facts say.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThreadId {
    pub host: rho_agent_types::EndpointId,
    pub message: rho_agent_types::MessageId,
}

impl ThreadId {
    pub const KIND: &str = "thread";

    /// The thread as text after `thread:`.
    pub fn key(&self) -> String {
        Self::key_under(&self.host, self.message).to_string()
    }

    fn key_under(
        host: &impl std::fmt::Display,
        message: rho_agent_types::MessageId,
    ) -> impl std::fmt::Display {
        struct Key<'a, H>(&'a H, u64);
        impl<H: std::fmt::Display> std::fmt::Display for Key<'_, H> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}/{}", self.0, self.1)
            }
        }
        Key(host, message.0.0)
    }

    pub fn parse(rest: &str) -> Option<Self> {
        let (host, message) = rest.split_once('/')?;
        Some(Self {
            host: host.parse().ok()?,
            message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(message.parse().ok()?)),
        })
    }
}

impl std::fmt::Display for ThreadId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}:{}", Self::KIND, self.key())
    }
}

#[cfg(test)]
mod thread_id_tests {
    use super::*;

    #[test]
    fn a_thread_id_reads_its_own_text() {
        let id = ThreadId {
            host: rho_agent_types::EndpointId([0; 32]),
            message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(41)),
        };
        assert_eq!(
            id.to_string(),
            "thread:yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy/41"
        );
        assert_eq!(ThreadId::parse(&id.key()), Some(id));
        assert_eq!(ThreadId::parse("abc"), None);
        assert_eq!(ThreadId::parse("zz/1"), None);
    }
}
