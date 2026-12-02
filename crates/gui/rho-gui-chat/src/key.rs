//! Which thread a [`crate::thread::Thread`] screen shows, and where it
//! lives (`chat.Thread`): one screen for every thread, its zone in its
//! identity. A thread is a host's, or this device's while it is unsent,
//! or a `🔒` local one, sealed in the user's ledger, that no host is ever
//! sent. What the screen reads and writes follows from which.

use rho_chat::{LocalThreadId, ThreadId, UnsentId};
use rho_dealer::{Address, Addressed as _};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ThreadKey {
    /// A thread a host's log holds.
    Remote(ThreadId),
    /// A thread this device is writing that no host has yet.
    Unsent(UnsentId),
    /// A `🔒` local thread.
    Local(LocalThreadId),
}

impl ThreadKey {
    pub(crate) fn from_address(address: &Address) -> Option<Self> {
        if let Some(id) = ThreadId::from_address(address) {
            return Some(Self::Remote(id));
        }
        if let Some(id) = UnsentId::from_address(address) {
            return Some(Self::Unsent(id));
        }
        LocalThreadId::from_address(address).map(Self::Local)
    }

    pub(crate) fn address(self) -> Address {
        match self {
            Self::Remote(id) => id.address(),
            Self::Unsent(id) => id.address(),
            Self::Local(id) => id.address(),
        }
    }

    /// The host's thread, for what only a host's thread has.
    pub(crate) fn remote(self) -> Option<ThreadId> {
        match self {
            Self::Remote(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn is_local(self) -> bool {
        matches!(self, Self::Local(_))
    }

    /// What an empty draft says it is for: a reply to a host's thread, the
    /// first words of one not sent yet, or an entry of a `🔒` one.
    pub(crate) fn placeholder(self) -> &'static str {
        match self {
            Self::Remote(_) => "Reply…",
            Self::Unsent(_) | Self::Local(_) => "Write…",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each zone's address comes back as the same key, and an address of
    /// no thread is none.
    #[test]
    fn a_thread_key_is_its_address() {
        let remote = ThreadId {
            host: rho_agent_types::EndpointId([3; 32]),
            message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(9)),
        };
        for key in [
            ThreadKey::Remote(remote),
            ThreadKey::Unsent(UnsentId(42)),
            ThreadKey::Local(LocalThreadId(uuid::Uuid::from_u128(7))),
        ] {
            assert_eq!(ThreadKey::from_address(&key.address()), Some(key));
        }
    }

    #[test]
    fn an_empty_draft_says_what_it_is_for() {
        let remote = ThreadId {
            host: rho_agent_types::EndpointId([3; 32]),
            message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(9)),
        };
        let placeholders = [
            ThreadKey::Remote(remote),
            ThreadKey::Unsent(UnsentId(42)),
            ThreadKey::Local(LocalThreadId(uuid::Uuid::from_u128(7))),
        ]
        .map(ThreadKey::placeholder);
        assert_eq!(placeholders, ["Reply…", "Write…", "Write…"]);
        assert_eq!(ThreadKey::from_address(&Address::new("desk", "")), None);
    }
}
