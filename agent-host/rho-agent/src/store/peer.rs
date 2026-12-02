//! What one agent on this host writes to another (`agents.message`): the
//! host's own, never chat. No client sees it, and it hangs under no thread;
//! the user reads it in the two agents' logs (`:log`), where the sender's
//! call and the receiver's input both are.
//!
//! A message takes its id from the chat log's sequence
//! ([`super::mail::next_seq`]), so an agent's inbox reads the user's words
//! and its peers' in the one order they were written, and its one
//! `delivered` cursor (the newest message a request carried) says how far
//! it read both. The log keeps a gap where each one is.

use redb::TableDefinition;
use rho_agent_types::{AgentId, ChatSeq, ContentPart, Message, MessageId, Revision, UnixMs, Voice};
use rho_db::{ReadTxn, Sen, SenValue, WriteTxn};
use senax_encoder::{Decode, Encode};

use super::{Appended, tell};

/// Each message by its id.
const PEER_MAIL: TableDefinition<u64, Sen<PeerMail>> = TableDefinition::new("peer_mail");
/// `(agent, message)`: what each agent receives from its peers, in order.
const PEER_INBOX: TableDefinition<(AgentId, u64), ()> = TableDefinition::new("peer_inbox");

/// One agent's words to another.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
struct PeerMail {
    at: UnixMs,
    from: AgentId,
    to: AgentId,
    /// The thread the sender works in, where the receiver may read what it
    /// is about; `None` for a sender in no thread.
    thread: Option<MessageId>,
    content: Vec<ContentPart>,
}

impl PeerMail {
    /// It as the agents read a message: from its sender to its receiver,
    /// under the sender's thread.
    fn message(self, id: u64) -> Message {
        Message {
            id: MessageId(ChatSeq(id)),
            at: self.at,
            parent: self.thread,
            retry_of: None,
            thread_reply: None,
            from: rho_agent_types::Address::Agent(self.from),
            voice: Voice::ToAgent(self.to),
            content: self.content,
            revision: Revision::Original,
        }
    }
}

pub(super) fn init_peer_tables(write: &mut WriteTxn) {
    write.open_table(PEER_MAIL);
    write.open_table(PEER_INBOX);
}

/// The newest id a peer message took.
pub(super) fn last_seq(write: &mut WriteTxn) -> Option<u64> {
    write
        .open_table(PEER_MAIL)
        .iter()
        .next_back()
        .map(|(key, _)| key.value())
}

/// What `agent`'s peers wrote it after `after`, in order.
pub(super) fn peer_inbox(read: &ReadTxn, agent: AgentId, after: ChatSeq) -> Vec<Message> {
    let seqs: Vec<u64> = read
        .open_table(PEER_INBOX)
        .range((agent, after.0 + 1)..=(agent, u64::MAX))
        .map(|(key, _)| key.value().1)
        .collect();
    let mail = read.open_table(PEER_MAIL);
    seqs.into_iter()
        .map(|seq| {
            mail.get(seq)
                .expect("a peer inbox names a message")
                .value()
                .into_owned()
                .message(seq)
        })
        .collect()
}

pub trait PeerRead {
    /// One agent's words to another, as its receiver reads them.
    fn peer_message(&self, id: MessageId) -> Option<Message>;
}

impl PeerRead for ReadTxn {
    fn peer_message(&self, id: MessageId) -> Option<Message> {
        let mail = self.open_table(PEER_MAIL).get(id.0.0)?.value().into_owned();
        Some(mail.message(id.0.0))
    }
}

pub trait PeerWrite {
    /// `from`'s words to `to`, for `to` alone, written from `thread`.
    fn post_peer(
        &mut self,
        at: UnixMs,
        from: AgentId,
        to: AgentId,
        thread: Option<MessageId>,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<MessageId>;
}

impl PeerWrite for WriteTxn {
    fn post_peer(
        &mut self,
        at: UnixMs,
        from: AgentId,
        to: AgentId,
        thread: Option<MessageId>,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<MessageId> {
        anyhow::ensure!(from != to, "a word to an agent needs two different agents");
        let seq = super::mail::next_seq(self);
        let mail = PeerMail {
            at,
            from,
            to,
            thread,
            content,
        };
        self.open_table(PEER_MAIL)
            .insert(seq.0, SenValue::borrowed(&mail));
        self.open_table(PEER_INBOX).insert((to, seq.0), ());
        tell(self, Appended::Peer(seq));
        Ok(MessageId(seq))
    }
}
