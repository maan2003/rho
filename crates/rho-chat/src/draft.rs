//! What the user is writing on this device and has not sent: the draft
//! at the top of each thread (`chat.Draft`), and the unsent threads,
//! fresh threads and forked tangents no host has yet (`chat.flow Start a
//! thread`). Both stay on the device they were written on, through a
//! restart ([`crate::cache`]); a `🔒` local thread's draft is kept the same
//! way and no path sends it to a host.

use std::ops::Range;

use rho_agent_types::{EndpointId, UnixMs};

use crate::ThreadId;

/// A thread's unsent words.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    /// The byte ranges of `text` the user pasted, which the editor tracks:
    /// a `:token` never acts inside one.
    pub pasted: Vec<Range<usize>>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// A thread this device is writing that no host has yet: a fresh thread,
/// or a tangent forked under a message (`under`), named `unsent:<id>`
/// ([`crate::UnsentId`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsent {
    /// When it was opened, which orders it among the places.
    pub at: UnixMs,
    pub draft: Draft,
    /// The labels it was opened with as visible text, `:rho `, which do
    /// not make it any less empty ([`Self::is_empty`]).
    pub carried: String,
    /// The thread it was opened from: where a start goes when nothing in
    /// its words names a host.
    pub origin: Option<ThreadId>,
    /// The message a forked tangent hangs under; none for a fresh thread.
    pub under: Option<ThreadId>,
    pub state: UnsentState,
}

/// Where an unsent thread is: being written, or sent and waiting for its
/// host to give it a thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnsentState {
    #[default]
    Writing,
    /// In the outbox to this host, under the thread's own id; the words
    /// stay as sent until the host has them.
    Sending(EndpointId),
}

impl Unsent {
    /// A thread opened now, its draft holding `carried`.
    pub fn new(carried: String, origin: Option<ThreadId>, under: Option<ThreadId>) -> Self {
        Self {
            at: UnixMs::now(),
            draft: Draft {
                text: carried.clone(),
                pasted: Vec::new(),
            },
            carried,
            origin,
            under,
            state: UnsentState::Writing,
        }
    }

    /// Whether the user wrote nothing in it: no words, or only the labels
    /// it was opened with. Such a thread goes when it is closed.
    pub fn is_empty(&self) -> bool {
        let text = self.draft.text.trim();
        text.is_empty() || text == self.carried.trim()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unsent thread holding only what it was opened with, give or
    /// take spaces around it, is empty; a word more, or the carried label
    /// changed, is not.
    #[test]
    fn an_unsent_thread_holding_only_its_carried_labels_is_empty() {
        let mut unsent = Unsent::new(":rho ".into(), None, None);
        assert_eq!(unsent.draft.text, ":rho ");
        for (text, empty) in [
            ("", true),
            ("   ", true),
            (":rho", true),
            ("  :rho  \n", true),
            (":rho fix it", false),
            (":rhoo", false),
            (":tide", false),
            ("fix it", false),
        ] {
            unsent.draft.text = text.into();
            assert_eq!(unsent.is_empty(), empty, "{text:?}");
        }
        let mut blank = Unsent::new(String::new(), None, None);
        assert!(blank.is_empty());
        blank.draft.text = "x".into();
        assert!(!blank.is_empty());
    }
}
