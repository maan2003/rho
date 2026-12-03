//! The host's chat ([`rho_agent_types::ChatEvent`]): one log, and the
//! indexes folded from it in the commit of every append. Its sequence
//! skips the ids peer mail took ([`super::peer`]).
//!
//! The log holds a forest of messages. A root is a thread, or, in logs
//! older hosts wrote, an agent's words to itself: the container of agent
//! mail in no thread (`AGENT_MAIL_NAME`). Each message keeps its parent now
//! (`PARENT`) and each parent its children (`CHILDREN`), so a thread is
//! read as a range and a move rewrites two rows. Membership is explicit per
//! thread (`MEMBERS`) and read up the chain of parents: the nearest
//! record for an agent decides, so a join on a root is a bot in a channel
//! and a leave on a subthread cuts that branch. An agent's words to the
//! user are readable in their thread but never delivered to agents. The
//! user's words go to their recipients' inboxes when written, so delivery
//! reads only its own inbox, and peer mail's beside it.

use redb::TableDefinition;
use rho_agent_types::{
    Address, AgentId, ChatEvent, ChatRecord, ChatSeq, ContentPart, FLASH_LIFETIME, LabelBinding,
    LabelName, Message, MessageId, Revision, UnixMs, Voice,
};
use rho_db::{ReadTxn, Sen, SenValue, WriteTxn};
use senax_encoder::{Decode, Encode};

use super::{Appended, LabelRead as _, LabelWrite as _, tell};

// Table names are stable on disk across the mail protocol rename.
const MAIL_LOG: TableDefinition<u64, Sen<ChatRecord>> = TableDefinition::new("chat_log");
/// A message's parent now; zero for a root.
const PARENT: TableDefinition<u64, u64> = TableDefinition::new("chat_parent");
/// `(parent, message)`: a thread's messages in order, under zero the roots.
const CHILDREN: TableDefinition<(u64, u64), ()> = TableDefinition::new("chat_children");
/// `(thread, agent)`: what the agent last said about the thread, joined
/// (`true`) or left.
const MEMBERS: TableDefinition<(u64, AgentId), bool> = TableDefinition::new("chat_members");
/// `(agent, message)`: what each agent receives, in order.
const INBOX: TableDefinition<(AgentId, u64), ()> = TableDefinition::new("chat_inbox");
/// The user's posts by the client's own id for them, so a resend is
/// logged once: the seq of the event the post made.
const CLIENT_IDS: TableDefinition<u64, u64> = TableDefinition::new("chat_client_ids");
/// The first Joined names where an agent's work began.
const FIRST_THREAD: TableDefinition<AgentId, u64> = TableDefinition::new("chat_first_thread");
/// Each stop the system bot posted, by its sender `(agent, since, stop)`:
/// the stop mail is its own deduplication record (`post_stop`), found
/// here rather than by reading the log.
const STOPS: TableDefinition<(AgentId, u64, u8), u64> = TableDefinition::new("chat_stops");
/// A thread's given name, when it has one.
const NAMES: TableDefinition<u64, String> = TableDefinition::new("chat_names");
/// A thread's canvas, when it has one (`chat.Canvas`): the agent that drew
/// it, the seq of the [`ChatEvent::Canvas`] that set it, and its source.
/// The log names each version; only the latest source is kept, here.
const CANVASES: TableDefinition<u64, (AgentId, u64, String)> =
    TableDefinition::new("chat_canvases");

/// `(message, latest edit/delete event)`, pointing into the log rather than
/// copying its body. The original posting still owns the identity.
const REVISIONS: TableDefinition<u64, u64> = TableDefinition::new("chat_revisions");

/// What the agent-mail container says: the root every conversation
/// between agents in no thread hangs under.
pub(super) const AGENT_MAIL_NAME: &str = "Agent mail";

/// The root of the forest in the children index.
const ROOT: u64 = 0;

/// A message as its sender gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMessage {
    pub from: Address,
    pub voice: Voice,
    pub content: Vec<ContentPart>,
}

/// A thread's canvas as the host holds it (`chat.Canvas`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanvasSource {
    pub agent: AgentId,
    /// The seq of the [`ChatEvent::Canvas`] that set this source.
    pub version: ChatSeq,
    pub source: String,
}

/// A thread as a reader needs it: its messages are read separately.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct ThreadHead {
    pub id: MessageId,
    /// Its given name, or the first line of its message.
    pub name: String,
    /// From the root down to this thread, each by id and name.
    pub path: Vec<(MessageId, String)>,
    /// Who receives what is posted in it, by the nearest record up the
    /// chain, in the order they joined.
    pub members: Vec<AgentId>,
    /// The labels its root carries.
    pub labels: Vec<LabelName>,
}

/// A search hit in the current (not historical) mail.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct MailHit {
    pub thread: MessageId,
    pub message: MessageId,
    pub subject: String,
    pub excerpt: String,
}

fn seq_of(parent: Option<MessageId>) -> u64 {
    parent.map_or(ROOT, |parent| parent.0.0)
}

fn parent_of(seq: u64) -> Option<MessageId> {
    (seq != ROOT).then_some(MessageId(ChatSeq(seq)))
}

pub trait MailRead {
    /// The newest event; zero for none.
    fn mail_head(&self) -> ChatSeq;
    /// Up to `limit` events after `after`, in order.
    fn mail_since(&self, after: ChatSeq, limit: usize) -> Vec<ChatRecord>;
    /// A message, under its parent now.
    fn message(&self, id: MessageId) -> Option<Message>;
    /// The thread under `id`, if `id` is a message.
    fn thread(&self, id: MessageId) -> Option<ThreadHead>;
    /// Whether anyone named `thread`: the user, an agent or the host.
    fn is_named(&self, thread: MessageId) -> bool;
    /// The thread's canvas, if it has one.
    fn canvas(&self, thread: MessageId) -> Option<CanvasSource>;
    /// A thread's `newest` latest messages, oldest first; the roots for
    /// `None`.
    fn thread_messages(&self, thread: Option<MessageId>, newest: usize) -> Vec<Message>;
    /// Who receives a message posted under `parent`: the agents whose
    /// nearest membership record up the chain is a join, oldest join first.
    fn members_under(&self, parent: Option<MessageId>) -> Vec<AgentId>;
    /// What `agent` receives after `after`, in order.
    fn inbox(&self, agent: AgentId, after: ChatSeq) -> Vec<Message>;
    fn recipients_of(&self, message: &Message) -> Vec<AgentId>;
    /// The enclosing root for any mail.
    fn root_of(&self, message: MessageId) -> Option<MessageId>;
    fn posted_by_client(&self, client_id: u64) -> Option<MessageId>;
    /// Messages with every word of `query`, newest first, in threads that
    /// carry `label` when it names one.
    fn search_mail(
        &self,
        query: &str,
        label: Option<&rho_agent_types::LabelName>,
        limit: usize,
    ) -> anyhow::Result<Vec<MailHit>>;
    /// The thread a message is read in: a root is its own, and any other
    /// message is in the thread of its parent, the root's or a tangent's.
    fn mail_thread(&self, message: &Message) -> MessageId;
    fn first_thread(&self, agent: AgentId) -> Option<MessageId>;
    fn flash_deadlines(&self) -> Vec<(MessageId, UnixMs)>;
}

impl MailRead for ReadTxn {
    fn mail_head(&self) -> ChatSeq {
        self.open_table(MAIL_LOG)
            .iter()
            .next_back()
            .map_or(ChatSeq::ZERO, |(key, _)| ChatSeq(key.value()))
    }

    fn mail_since(&self, after: ChatSeq, limit: usize) -> Vec<ChatRecord> {
        self.open_table(MAIL_LOG)
            .range(after.0 + 1..)
            .take(limit)
            .map(|(_, record)| record.value().into_owned())
            .collect()
    }

    fn message(&self, id: MessageId) -> Option<Message> {
        let record = self.open_table(MAIL_LOG).get(id.0.0)?.value().into_owned();
        let mut message = Message::from_record(&record)?;
        message.parent = parent_of(
            self.open_table(PARENT)
                .get(id.0.0)
                .expect("a message has a parent row")
                .value(),
        );
        if let Some(revision) = self.open_table(REVISIONS).get(id.0.0) {
            let record = self
                .open_table(MAIL_LOG)
                .get(revision.value())
                .expect("a revision is a mail event")
                .value()
                .into_owned();
            apply_revision(&mut message, &record, |seq| {
                self.open_table(MAIL_LOG)
                    .get(seq.0)
                    .expect("mail version")
                    .value()
                    .into_owned()
            });
        }
        Some(message)
    }

    fn thread(&self, id: MessageId) -> Option<ThreadHead> {
        let names = self.open_table(NAMES);
        let name_of = |message: &Message| {
            names
                .get(message.id.0.0)
                .map(|name| name.value())
                .unwrap_or_else(|| message.headline())
        };
        let anchor = self.message(id)?;
        let mut path = vec![(id, name_of(&anchor))];
        let mut cursor = anchor.parent;
        while let Some(parent) = cursor {
            let message = self.message(parent).expect("a parent is a message");
            path.push((parent, name_of(&message)));
            cursor = message.parent;
        }
        path.reverse();
        let labels = self.thread_labels(path[0].0);
        Some(ThreadHead {
            id,
            name: path.last().expect("the path ends in the thread").1.clone(),
            path,
            members: self.members_under(Some(id)),
            labels,
        })
    }

    fn is_named(&self, thread: MessageId) -> bool {
        self.open_table(NAMES).get(thread.0.0).is_some()
    }

    fn canvas(&self, thread: MessageId) -> Option<CanvasSource> {
        let (agent, version, source) = self.open_table(CANVASES).get(thread.0.0)?.value();
        Some(CanvasSource {
            agent,
            version: ChatSeq(version),
            source,
        })
    }

    fn thread_messages(&self, thread: Option<MessageId>, newest: usize) -> Vec<Message> {
        let parent = seq_of(thread);
        let mut seqs: Vec<u64> = self
            .open_table(CHILDREN)
            .range((parent, 0)..=(parent, u64::MAX))
            .rev()
            .take(newest)
            .map(|(key, _)| key.value().1)
            .collect();
        seqs.reverse();
        seqs.into_iter()
            .map(|seq| {
                self.message(MessageId(ChatSeq(seq)))
                    .expect("a thread names its messages")
            })
            .collect()
    }

    fn members_under(&self, parent: Option<MessageId>) -> Vec<AgentId> {
        let members = self.open_table(MEMBERS);
        let parents = self.open_table(PARENT);
        let mut decided: Vec<(AgentId, bool)> = Vec::new();
        let mut cursor = seq_of(parent);
        while cursor != ROOT {
            let records = members
                .range((cursor, AgentId::MIN)..=(cursor, AgentId::MAX))
                .map(|(key, joined)| (key.value().1, joined.value()))
                .collect();
            decide(&mut decided, records);
            cursor = parents.get(cursor).expect("a thread is a message").value();
        }
        joined(decided)
    }

    fn inbox(&self, agent: AgentId, after: ChatSeq) -> Vec<Message> {
        let seqs: Vec<u64> = self
            .open_table(INBOX)
            .range((agent, after.0 + 1)..=(agent, u64::MAX))
            .map(|(key, _)| key.value().1)
            .collect();
        let mut messages: Vec<Message> = seqs
            .into_iter()
            .map(|seq| {
                self.message(MessageId(ChatSeq(seq)))
                    .expect("an inbox names a message")
            })
            .filter(|message| {
                !matches!(message.revision, Revision::Deleted | Revision::TakenBack { .. })
                    // Older inbox indexes can still contain agents'
                    // words to the user.
                    && !user_facing(message.from, message.voice)
            })
            .collect();
        // The user's words and the agent's peers', in the order written.
        messages.extend(super::peer::peer_inbox(self, agent, after));
        messages.sort_by_key(|message| message.id);
        messages
    }

    fn recipients_of(&self, message: &Message) -> Vec<AgentId> {
        recipients(message.from, message.voice, || {
            self.members_under(message.parent)
        })
    }

    fn root_of(&self, mut message: MessageId) -> Option<MessageId> {
        let parents = self.open_table(PARENT);
        while let Some(parent) = parent_of(parents.get(message.0.0)?.value()) {
            message = parent;
        }
        Some(message)
    }

    fn posted_by_client(&self, client_id: u64) -> Option<MessageId> {
        self.open_table(CLIENT_IDS)
            .get(client_id)
            .map(|row| MessageId(ChatSeq(row.value())))
    }

    fn search_mail(
        &self,
        query: &str,
        label: Option<&rho_agent_types::LabelName>,
        limit: usize,
    ) -> anyhow::Result<Vec<MailHit>> {
        let query = query.to_lowercase();
        let terms = query.split_whitespace().collect::<Vec<_>>();
        anyhow::ensure!(!terms.is_empty(), "search needs words");
        if let Some(label) = label {
            anyhow::ensure!(self.label(label).is_some(), "no label :{label}");
        }
        let names = self.open_table(NAMES);
        let name_of = |message: &Message| {
            names
                .get(message.id.0.0)
                .map(|name| name.value())
                .unwrap_or_else(|| message.headline())
        };
        let mut hits = Vec::new();
        let parents = self.open_table(PARENT);
        let mut candidates = parents
            .iter()
            .rev()
            .map(|(key, _)| MessageId(ChatSeq(key.value())));
        for id in &mut candidates {
            if hits.len() == limit {
                break;
            }
            let mail = self.message(id).expect("a parent row names a message");
            if mail.revision == Revision::Deleted {
                continue;
            }
            let thread = self.mail_thread(&mail);
            let mut root = id;
            while let Some(parent) =
                parent_of(parents.get(root.0.0).expect("known message").value())
            {
                root = parent;
            }
            if label.is_some_and(|label| !self.thread_labels(root).contains(label)) {
                continue;
            }
            let body = mail.text();
            let subject = name_of(&self.message(thread).expect("a thread is a message"));
            let searchable = if id == thread {
                format!("{subject}\n{body}").to_lowercase()
            } else {
                // A subject names its thread once; it does not make each reply
                // a hit.
                body.to_lowercase()
            };
            if terms.iter().all(|term| searchable.contains(term)) {
                let excerpt = body
                    .lines()
                    .find(|line| terms.iter().any(|term| line.to_lowercase().contains(term)))
                    .unwrap_or(&body)
                    .chars()
                    .take(180)
                    .collect();
                hits.push(MailHit {
                    thread,
                    message: id,
                    subject,
                    excerpt,
                });
            }
        }
        Ok(hits)
    }

    fn first_thread(&self, agent: AgentId) -> Option<MessageId> {
        self.open_table(FIRST_THREAD)
            .get(agent)
            .map(|thread| MessageId(ChatSeq(thread.value())))
    }

    fn flash_deadlines(&self) -> Vec<(MessageId, UnixMs)> {
        let log = self.open_table(MAIL_LOG);
        let revisions = self.open_table(REVISIONS);
        log.iter()
            .filter_map(|(_, row)| {
                let record = row.value().into_owned();
                if !matches!(
                    record.event,
                    ChatEvent::Posted {
                        voice: Voice::Flash,
                        ..
                    }
                ) {
                    return None;
                }
                if revisions.get(record.seq.0).is_some_and(|seq| {
                    matches!(
                        log.get(seq.value())
                            .expect("a revision is a chat event")
                            .value()
                            .into_owned()
                            .event,
                        ChatEvent::Deleted { .. }
                    )
                }) {
                    return None;
                }
                Some((MessageId(record.seq), record.at + FLASH_LIFETIME))
            })
            .collect()
    }

    fn mail_thread(&self, message: &Message) -> MessageId {
        message.parent.unwrap_or(message.id)
    }
}

/// Agents' words to the user speak to the user, not to every agent reading the
/// thread.
fn user_facing(sender: Address, voice: Voice) -> bool {
    match sender {
        Address::System { .. } | Address::StartFailed => true,
        Address::Agent(_) => !matches!(voice, Voice::ToAgent(_)),
        Address::User => false,
    }
}

/// Delivery is fixed by the record, not by which process happens to be
/// running: the user's words reach the thread's members, and an agent's
/// words to another reach that agent alone.
fn recipients(
    sender: Address,
    voice: Voice,
    members: impl FnOnce() -> Vec<AgentId>,
) -> Vec<AgentId> {
    match (sender, voice) {
        (Address::User, _) => members(),
        (Address::Agent(from), Voice::ToAgent(to)) if from != to => vec![to],
        _ => Vec::new(),
    }
}

/// The two agents a word between agents is between; none for anything
/// else, the agent-mail container among it.
fn peer_pair(from: Address, voice: Voice) -> Option<[AgentId; 2]> {
    let (Address::Agent(from), Voice::ToAgent(to)) = (from, voice) else {
        return None;
    };
    if from == to {
        return None;
    }
    let mut pair = [from, to];
    pair.sort_unstable();
    Some(pair)
}

/// Decides each agent by the nearest record up the chain: a record for an
/// agent already decided says nothing new.
fn decide(decided: &mut Vec<(AgentId, bool)>, records: Vec<(AgentId, bool)>) {
    for (agent, joined) in records {
        if decided.iter().all(|(known, _)| *known != agent) {
            decided.push((agent, joined));
        }
    }
}

fn joined(decided: Vec<(AgentId, bool)>) -> Vec<AgentId> {
    decided
        .into_iter()
        .filter_map(|(agent, joined)| joined.then_some(agent))
        .collect()
}

/// [`MailRead::members_under`] on a write transaction.
fn members_under_write(write: &mut WriteTxn, parent: Option<MessageId>) -> Vec<AgentId> {
    let mut decided: Vec<(AgentId, bool)> = Vec::new();
    let mut cursor = seq_of(parent);
    while cursor != ROOT {
        let records = write
            .open_table(MEMBERS)
            .range((cursor, AgentId::MIN)..=(cursor, AgentId::MAX))
            .map(|(key, joined)| (key.value().1, joined.value()))
            .collect();
        decide(&mut decided, records);
        cursor = write
            .open_table(PARENT)
            .get(cursor)
            .expect("a thread is a message")
            .value();
    }
    joined(decided)
}

pub trait MailWrite {
    fn init_mail_tables(&mut self);
    /// The enclosing root for any mail, as this write sees it: a message it
    /// posted is there before it commits.
    fn root_now(&mut self, message: MessageId) -> Option<MessageId>;
    /// A message under `parent`, or a root. With `client_id`, a message
    /// already posted under that id is returned instead of a second one.
    fn post(
        &mut self,
        at: UnixMs,
        parent: Option<MessageId>,
        message: NewMessage,
        client_id: Option<u64>,
    ) -> anyhow::Result<MessageId>;
    /// A user reply uses thread membership; its card mark is not routing.
    fn post_user_reply(
        &mut self,
        at: UnixMs,
        parent: Option<MessageId>,
        reply: rho_agent_types::ThreadReply,
        content: Vec<ContentPart>,
        client_id: u64,
    ) -> anyhow::Result<MessageId>;
    /// The user's words that start work, logged once per `client_id`: a
    /// thread's opening as a root, or, under a thread, a retry of the
    /// refused start `retry_of`.
    fn post_user_start(
        &mut self,
        at: UnixMs,
        thread: Option<MessageId>,
        retry_of: Option<MessageId>,
        content: Vec<ContentPart>,
        client_id: u64,
    ) -> anyhow::Result<MessageId>;
    fn post_flash(
        &mut self,
        at: UnixMs,
        thread: MessageId,
        author: AgentId,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<MessageId>;
    /// Apply the original post's deadline even after edits or a host restart.
    fn expire_flash(&mut self, at: UnixMs, id: MessageId) -> bool;
    /// The host hands an existing message to an agent it did not reach when
    /// posted: a swarm's agent a label joined, or the agent a retry started.
    /// Its words and position do not change.
    fn deliver(&mut self, agent: AgentId, message: MessageId);
    /// The agent's live message in this thread since the user's last one.
    fn live_project_mail(&mut self, thread: MessageId, agent: AgentId) -> Option<MessageId>;
    fn mail_version(&mut self, mail: MessageId) -> Option<ChatSeq>;
    /// Mark a still-current version taken back, without erasing its words.
    fn take_back_mail(
        &mut self,
        at: UnixMs,
        author: AgentId,
        mail: MessageId,
        version: Option<ChatSeq>,
    );

    /// Change an agent's own words, except a message the user answered.
    /// The voice stays as it was posted.
    fn edit(
        &mut self,
        at: UnixMs,
        agent: AgentId,
        message: MessageId,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<()>;
    fn delete(&mut self, at: UnixMs, agent: AgentId, message: MessageId) -> anyhow::Result<()>;
    /// A stop is logged at most once for a particular agent and start time.
    fn post_stop(
        &mut self,
        at: UnixMs,
        thread: MessageId,
        sender: Address,
        text: String,
    ) -> anyhow::Result<Option<MessageId>>;
    /// Puts a message and its thread under `parent`, or among the roots. A
    /// move to where it is logs nothing.
    fn reparent(
        &mut self,
        at: UnixMs,
        message: MessageId,
        parent: Option<MessageId>,
    ) -> anyhow::Result<()>;
    /// `agent` receives `thread` and what is below it from now on. Logs
    /// nothing when the thread's own record already says so.
    fn join(&mut self, at: UnixMs, thread: MessageId, agent: AgentId) -> anyhow::Result<()>;
    /// `agent` joins `thread` and receives what the user said in it, its
    /// tangents among it, from `from` on, as a member all along would
    /// have: an agent started for a thread reads the words that came
    /// while it was being made.
    fn join_from(
        &mut self,
        at: UnixMs,
        thread: MessageId,
        from: MessageId,
        agent: AgentId,
    ) -> anyhow::Result<()>;
    /// `agent` stops receiving `thread` and what is below it. Logs nothing
    /// when the thread's own record already says so, or when nothing up the
    /// chain made it a member.
    fn leave(&mut self, at: UnixMs, thread: MessageId, agent: AgentId) -> anyhow::Result<()>;
    /// The agents that would read a message under `parent`: its members
    /// whose agent is still on the host.
    fn readers_under(&mut self, parent: MessageId) -> Vec<AgentId>;
    /// Names a thread; empty takes the name back. A name it has logs
    /// nothing.
    fn name(&mut self, at: UnixMs, thread: MessageId, name: String) -> anyhow::Result<()>;
    /// Sets the thread's canvas to `source`, drawn by `agent`, or with
    /// none takes it away. Logs nothing when it already holds that.
    fn set_canvas(
        &mut self,
        at: UnixMs,
        thread: MessageId,
        canvas: Option<(AgentId, String)>,
    ) -> anyhow::Result<()>;
    /// Names a thread nothing has named: an existing name wins, whoever
    /// gave it. Whether the thread was named now.
    fn name_unnamed(&mut self, at: UnixMs, thread: MessageId, name: String)
    -> anyhow::Result<bool>;
    /// Binds a label, or with none removes it from the host and every
    /// thread. Logs nothing when it already binds that.
    fn set_label(&mut self, at: UnixMs, name: &LabelName, binding: Option<LabelBinding>);
    /// Calls the label `from` by `to`, which must be free, from now on.
    fn rename_label(&mut self, at: UnixMs, from: &LabelName, to: &LabelName) -> anyhow::Result<()>;
    /// The labels a thread, a root, carries, whole. A name that is no
    /// label yet becomes a plain tag. Logs nothing when they are the same.
    fn tag(&mut self, at: UnixMs, thread: MessageId, labels: Vec<LabelName>) -> anyhow::Result<()>;
    /// Replays one event into the indexes: what [`MailWrite::post`] and the
    /// others do after they append. The migration rebuilds the indexes
    /// with it.
    fn index_mail_event(&mut self, seq: ChatSeq, event: &ChatEvent);
}

/// The id the next event or message takes: past the log's newest and
/// past every agent's word to another ([`super::peer`]), which share it.
pub(super) fn next_seq(write: &mut WriteTxn) -> ChatSeq {
    let logged = write
        .open_table(MAIL_LOG)
        .iter()
        .next_back()
        .map(|(key, _)| key.value());
    let last = logged.max(super::peer::last_seq(write));
    last.map_or(ChatSeq(1), |last| ChatSeq(last).next())
}

pub(super) fn append(write: &mut WriteTxn, at: UnixMs, event: ChatEvent) -> ChatSeq {
    let seq = next_seq(write);
    write
        .open_table(MAIL_LOG)
        .insert(seq.0, SenValue::borrowed(&ChatRecord { seq, at, event }));
    tell(write, Appended::Mail(seq));
    seq
}

fn has_content(content: &[ContentPart]) -> bool {
    content.iter().any(|part| match part {
        ContentPart::Text { text } => !text.trim().is_empty(),
        _ => true,
    })
}

fn sent_before(write: &mut WriteTxn, client_id: Option<u64>) -> Option<ChatSeq> {
    let client_id = client_id?;
    write
        .open_table(CLIENT_IDS)
        .get(client_id)
        .map(|seq| ChatSeq(seq.value()))
}

fn is_message(write: &mut WriteTxn, id: MessageId) -> bool {
    write.open_table(PARENT).get(id.0.0).is_some()
}

fn parent_now(write: &mut WriteTxn, id: MessageId) -> Option<MessageId> {
    parent_of(
        write
            .open_table(PARENT)
            .get(id.0.0)
            .expect("a message has a parent row")
            .value(),
    )
}

/// Whether `ancestor` is `message` or above it.
fn is_above_or_self(write: &mut WriteTxn, ancestor: MessageId, message: MessageId) -> bool {
    let mut cursor = Some(message);
    while let Some(id) = cursor {
        if id == ancestor {
            return true;
        }
        cursor = parent_now(write, id);
    }
    false
}

pub(super) fn direct_pair_at(write: &mut WriteTxn, id: MessageId) -> Option<[AgentId; 2]> {
    let row = write.open_table(MAIL_LOG).get(id.0.0)?.value().into_owned();
    let ChatEvent::Posted { from, voice, .. } = row.event else {
        return None;
    };
    peer_pair(from, voice)
}

/// A direct conversation may be read one level down, but it cannot
/// produce user attention. Find the anchor even for a moved conversation,
/// a deleted posting, or a tangent inside the conversation.
fn peer_thread(write: &mut WriteTxn, id: MessageId) -> Option<(MessageId, [AgentId; 2])> {
    let mut cursor = Some(id);
    let mut thread = None;
    while let Some(id) = cursor {
        if let Some(pair) = direct_pair_at(write, id) {
            if thread.is_some_and(|(_, nearest)| nearest != pair) {
                break;
            }
            thread = Some((id, pair));
        }
        cursor = parent_now(write, id);
    }
    thread
}

/// The root agent mail in no thread hangs under: an agent's words to
/// itself, so no agent receives it and no one reads it as a thread. The
/// first agent to need it posts it.
pub(super) fn agent_mail_container(
    write: &mut WriteTxn,
    at: UnixMs,
    sender: AgentId,
) -> anyhow::Result<MessageId> {
    let roots: Vec<_> = write
        .open_table(CHILDREN)
        .range((ROOT, 0)..=(ROOT, u64::MAX))
        .rev()
        .map(|(key, _)| MessageId(ChatSeq(key.value().1)))
        .collect();
    for root in roots {
        if current_message(write, root).is_some_and(|root| {
            is_agent_mail_container(root.from, root.voice) && root.revision != Revision::Deleted
        }) {
            return Ok(root);
        }
    }
    write.post(
        at,
        None,
        NewMessage {
            from: Address::Agent(sender),
            voice: Voice::ToAgent(sender),
            content: vec![ContentPart::Text {
                text: AGENT_MAIL_NAME.into(),
            }],
        },
        None,
    )
}

/// The messages under `parent` now, or the roots, in order.
pub(super) fn children_in(write: &mut WriteTxn, parent: Option<MessageId>) -> Vec<MessageId> {
    let parent = seq_of(parent);
    write
        .open_table(CHILDREN)
        .range((parent, 0)..=(parent, u64::MAX))
        .map(|(key, _)| MessageId(ChatSeq(key.value().1)))
        .collect()
}

/// A thread's given name, or the first line of its message.
pub(super) fn name_in(write: &mut WriteTxn, message: &Message) -> String {
    write
        .open_table(NAMES)
        .get(message.id.0.0)
        .map(|name| name.value())
        .unwrap_or_else(|| message.headline())
}

/// The agents a thread's own records say joined it, not those above.
pub(super) fn joined_on(write: &mut WriteTxn, thread: MessageId) -> Vec<(AgentId, bool)> {
    write
        .open_table(MEMBERS)
        .range((thread.0.0, AgentId::MIN)..=(thread.0.0, AgentId::MAX))
        .map(|(key, joined)| (key.value().1, joined.value()))
        .collect()
}

/// Every event, in order: what a migration reads.
pub(super) fn log_in(write: &mut WriteTxn) -> Vec<ChatRecord> {
    write
        .open_table(MAIL_LOG)
        .iter()
        .map(|(_, record)| record.value().into_owned())
        .collect()
}

/// Whether a post with this sender and voice is the agent-mail container.
pub(super) fn is_agent_mail_container(from: Address, voice: Voice) -> bool {
    matches!((from, voice), (Address::Agent(from), Voice::ToAgent(to)) if from == to)
}

fn has_user_reply(write: &mut WriteTxn, mail: &Message) -> bool {
    // A dealt card keeps its identity if either message moves. Older
    // clients could answer a specific mail by posting directly under it.
    write
        .open_table(MAIL_LOG)
        .range(mail.id.0.0 + 1..)
        .any(|(_, row)| {
            let ChatEvent::Posted {
                from: Address::User,
                parent,
                retry_of,
                thread_reply,
                ..
            } = row.value().into_owned().event
            else {
                return false;
            };
            match thread_reply {
                Some(reply) => reply.settles.is_some_and(|seen| {
                    seen.message == mail.id && seen.version >= mail.version().0
                }),
                None => retry_of.or(parent) == Some(mail.id),
            }
        })
}

fn apply_revision(
    mail: &mut Message,
    revision: &ChatRecord,
    read: impl FnOnce(ChatSeq) -> ChatRecord,
) {
    if let ChatEvent::TakenBack { version, .. } = revision.event
        && version != mail.id.0
    {
        mail.apply_revision(&read(version));
    }
    mail.apply_revision(revision);
}

pub(super) fn current_message(write: &mut WriteTxn, id: MessageId) -> Option<Message> {
    let record = write.open_table(MAIL_LOG).get(id.0.0)?.value().into_owned();
    let mut message = Message::from_record(&record)?;
    let revision = write
        .open_table(REVISIONS)
        .get(id.0.0)
        .map(|seq| seq.value());
    if let Some(seq) = revision {
        let record = write
            .open_table(MAIL_LOG)
            .get(seq)
            .expect("a revision is a mail event")
            .value()
            .into_owned();
        apply_revision(&mut message, &record, |seq| {
            write
                .open_table(MAIL_LOG)
                .get(seq.0)
                .expect("mail version")
                .value()
                .into_owned()
        });
    }
    message.parent = parent_now(write, id);
    Some(message)
}

fn check_revision(write: &mut WriteTxn, agent: AgentId, id: MessageId) -> anyhow::Result<Message> {
    let mail =
        current_message(write, id).ok_or_else(|| anyhow::anyhow!("no message #{}", id.0.0))?;
    anyhow::ensure!(
        mail.from == Address::Agent(agent),
        "you can only change your own words"
    );
    anyhow::ensure!(
        !matches!(
            mail.revision,
            Revision::Deleted | Revision::TakenBack { .. }
        ),
        "#{} was deleted or taken back",
        id.0.0
    );
    anyhow::ensure!(
        mail.voice == Voice::Flash || !has_user_reply(write, &mail),
        "you cannot change #{}: the user already answered it",
        id.0.0
    );
    Ok(mail)
}

fn revise(
    write: &mut WriteTxn,
    at: UnixMs,
    mail: &Message,
    author: AgentId,
    content: Vec<ContentPart>,
) {
    if mail.content == content {
        return;
    }
    let event = ChatEvent::Revised {
        message: mail.id,
        author,
        content,
    };
    let seq = append(write, at, event.clone());
    write.index_mail_event(seq, &event);
}

fn post_kind(
    write: &mut WriteTxn,
    at: UnixMs,
    parent: Option<MessageId>,
    message: NewMessage,
    client_id: Option<u64>,
    retry_of: Option<MessageId>,
    thread_reply: Option<rho_agent_types::ThreadReply>,
) -> anyhow::Result<MessageId> {
    if let Some(seq) = sent_before(write, client_id) {
        return Ok(MessageId(seq));
    }
    if let Some(parent) = parent {
        anyhow::ensure!(is_message(write, parent), "no message {}", parent.0.0);
    }
    anyhow::ensure!(has_content(&message.content), "a message needs content");
    let NewMessage {
        from,
        voice,
        content,
    } = message;
    if let Some(retry_of) = retry_of {
        anyhow::ensure!(is_message(write, retry_of), "no message #{}", retry_of.0.0);
    }
    if let Some(parent) = parent
        && let Some((_, pair)) = peer_thread(write, parent)
        && let Address::Agent(agent) = from
    {
        anyhow::ensure!(
            peer_pair(from, voice) == Some(pair) && pair.contains(&agent),
            "write to the other agent to reply in a conversation between agents"
        );
    }
    let event = ChatEvent::Posted {
        parent,
        retry_of,
        thread_reply,
        from,
        voice,
        content,
    };
    let seq = append(write, at, event.clone());
    write.index_mail_event(seq, &event);
    if let Some(client_id) = client_id {
        write.open_table(CLIENT_IDS).insert(client_id, seq.0);
    }
    if let Some(thread) = parent {
        expire_older_flashes(write, at, thread, MessageId(seq));
    }
    Ok(MessageId(seq))
}

pub(super) fn mark_deleted(write: &mut WriteTxn, at: UnixMs, message: MessageId) {
    let event = ChatEvent::Deleted { message };
    let seq = append(write, at, event.clone());
    write.index_mail_event(seq, &event);
}

fn earlier_messages(write: &mut WriteTxn, thread: MessageId, after: MessageId) -> Vec<MessageId> {
    write
        .open_table(CHILDREN)
        .range((thread.0.0, 0)..(thread.0.0, after.0.0))
        .map(|(key, _)| MessageId(ChatSeq(key.value().1)))
        .collect()
}

// SPEC-chat-flash: a new item and any flash deletion commit as one log update.
fn expire_older_flashes(write: &mut WriteTxn, at: UnixMs, thread: MessageId, newer: MessageId) {
    for id in earlier_messages(write, thread, newer) {
        if flash_due(write, at, id).is_some() {
            mark_deleted(write, at, id);
        }
    }
}

fn flash_due(write: &mut WriteTxn, at: UnixMs, id: MessageId) -> Option<MessageId> {
    let flash = current_message(write, id)?;
    flash.flash_deadline().filter(|deadline| *deadline <= at)?;
    flash.parent
}

fn newer_visible(write: &mut WriteTxn, thread: MessageId, than: MessageId) -> bool {
    let newer: Vec<_> = write
        .open_table(CHILDREN)
        .range((thread.0.0, than.0.next().0)..=(thread.0.0, u64::MAX))
        .rev()
        .map(|(key, _)| MessageId(ChatSeq(key.value().1)))
        .collect();
    newer.into_iter().any(|id| {
        current_message(write, id).is_some_and(|message| message.revision != Revision::Deleted)
    })
}

impl MailWrite for WriteTxn {
    fn root_now(&mut self, mut message: MessageId) -> Option<MessageId> {
        if !is_message(self, message) {
            return None;
        }
        while let Some(parent) = parent_now(self, message) {
            message = parent;
        }
        Some(message)
    }

    fn init_mail_tables(&mut self) {
        self.open_table(MAIL_LOG);
        self.open_table(PARENT);
        self.open_table(CHILDREN);
        self.open_table(MEMBERS);
        self.open_table(INBOX);
        self.open_table(CLIENT_IDS);
        self.open_table(NAMES);
        self.open_table(CANVASES);
        self.open_table(REVISIONS);
        self.open_table(FIRST_THREAD);
        self.open_table(STOPS);
    }

    fn post(
        &mut self,
        at: UnixMs,
        parent: Option<MessageId>,
        message: NewMessage,
        client_id: Option<u64>,
    ) -> anyhow::Result<MessageId> {
        post_kind(self, at, parent, message, client_id, None, None)
    }

    fn post_user_reply(
        &mut self,
        at: UnixMs,
        parent: Option<MessageId>,
        reply: rho_agent_types::ThreadReply,
        content: Vec<ContentPart>,
        client_id: u64,
    ) -> anyhow::Result<MessageId> {
        post_kind(
            self,
            at,
            parent,
            NewMessage {
                from: Address::User,
                voice: Voice::Message,
                content,
            },
            Some(client_id),
            None,
            Some(reply),
        )
    }

    fn post_user_start(
        &mut self,
        at: UnixMs,
        thread: Option<MessageId>,
        retry_of: Option<MessageId>,
        content: Vec<ContentPart>,
        client_id: u64,
    ) -> anyhow::Result<MessageId> {
        post_kind(
            self,
            at,
            thread,
            NewMessage {
                from: Address::User,
                voice: Voice::Message,
                content,
            },
            Some(client_id),
            retry_of,
            None,
        )
    }

    fn post_flash(
        &mut self,
        at: UnixMs,
        thread: MessageId,
        author: AgentId,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<MessageId> {
        anyhow::ensure!(
            current_message(self, thread).is_some_and(|anchor| {
                anchor.voice == Voice::Message && anchor.revision != Revision::Deleted
            }),
            "a flash needs a thread"
        );
        let message = NewMessage {
            from: Address::Agent(author),
            voice: Voice::Flash,
            content,
        };
        post_kind(self, at, Some(thread), message, None, None, None)
    }

    fn expire_flash(&mut self, at: UnixMs, id: MessageId) -> bool {
        if let Some(thread) = flash_due(self, at, id)
            && newer_visible(self, thread, id)
        {
            mark_deleted(self, at, id);
            return true;
        }
        false
    }

    fn deliver(&mut self, agent: AgentId, message: MessageId) {
        self.open_table(INBOX).insert((agent, message.0.0), ());
        // The sequence did not move, but the workset can read new inbox mail.
        tell(self, Appended::Mail(message.0));
    }

    fn live_project_mail(&mut self, thread: MessageId, agent: AgentId) -> Option<MessageId> {
        // SPEC-live-mail: the same transaction checks the writer's
        // slot and appends the new message. Thread membership is the current
        // parent, but a thread, a root, starts with its opening message.
        let anchor = current_message(self, thread)?;
        let mut candidates: Vec<_> = self
            .open_table(CHILDREN)
            .range((thread.0.0, 0)..=(thread.0.0, u64::MAX))
            .rev()
            .map(|(key, _)| MessageId(ChatSeq(key.value().1)))
            .collect();
        if anchor.parent.is_none() {
            candidates.insert(candidates.partition_point(|id| *id > thread), thread);
        }
        for id in candidates {
            let mail = current_message(self, id).expect("a child is a message");
            if mail.from == Address::User {
                break;
            }
            if mail.from == Address::Agent(agent)
                && mail.voice == Voice::Message
                && !matches!(
                    mail.revision,
                    Revision::Deleted | Revision::TakenBack { .. }
                )
                && !has_user_reply(self, &mail)
            {
                return Some(id);
            }
        }
        None
    }

    fn mail_version(&mut self, mail: MessageId) -> Option<ChatSeq> {
        current_message(self, mail).map(|mail| mail.version().0)
    }

    fn take_back_mail(
        &mut self,
        at: UnixMs,
        author: AgentId,
        mail: MessageId,
        version: Option<ChatSeq>,
    ) {
        let Some(current) = current_message(self, mail) else {
            return;
        };
        if current.from != Address::Agent(author)
            || matches!(
                current.revision,
                Revision::Deleted | Revision::TakenBack { .. }
            )
            || version.is_some_and(|version| version != current.version().0)
        {
            return;
        }
        let version = self
            .open_table(REVISIONS)
            .get(mail.0.0)
            .map_or(mail.0, |found| ChatSeq(found.value()));
        let event = ChatEvent::TakenBack {
            message: mail,
            version,
            author,
        };
        let seq = append(self, at, event.clone());
        self.index_mail_event(seq, &event);
    }

    fn edit(
        &mut self,
        at: UnixMs,
        agent: AgentId,
        message: MessageId,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<()> {
        let mail = check_revision(self, agent, message)?;
        anyhow::ensure!(has_content(&content), "a message needs content");
        revise(self, at, &mail, agent, content);
        Ok(())
    }

    fn delete(&mut self, at: UnixMs, agent: AgentId, message: MessageId) -> anyhow::Result<()> {
        check_revision(self, agent, message)?;
        mark_deleted(self, at, message);
        Ok(())
    }

    fn post_stop(
        &mut self,
        at: UnixMs,
        thread: MessageId,
        sender: Address,
        text: String,
    ) -> anyhow::Result<Option<MessageId>> {
        anyhow::ensure!(
            matches!(sender, Address::System { .. }),
            "a stop is sent by the system bot"
        );
        if peer_thread(self, thread).is_some() {
            return Ok(None);
        }
        // The durable stop mail itself is the deduplication record, including
        // across host re-exec, and if its message or thread is later moved.
        if stop_key(sender).is_some_and(|key| self.open_table(STOPS).get(key).is_some()) {
            return Ok(None);
        }
        self.post(
            at,
            Some(thread),
            NewMessage {
                from: sender,
                voice: Voice::Message,
                content: vec![ContentPart::Text { text }],
            },
            None,
        )
        .map(Some)
    }

    fn reparent(
        &mut self,
        at: UnixMs,
        message: MessageId,
        parent: Option<MessageId>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(is_message(self, message), "no message {}", message.0.0);
        if let Some(parent) = parent {
            anyhow::ensure!(is_message(self, parent), "no message {}", parent.0.0);
            anyhow::ensure!(
                !is_above_or_self(self, message, parent),
                "a message does not move under itself"
            );
        }
        if parent_now(self, message) == parent {
            return Ok(());
        }
        let event = ChatEvent::Reparented { message, parent };
        let seq = append(self, at, event.clone());
        self.index_mail_event(seq, &event);
        if let Some(thread) = parent
            && current_message(self, message).is_some_and(|item| item.revision != Revision::Deleted)
        {
            expire_older_flashes(self, at, thread, message);
            self.expire_flash(at, message);
        }
        Ok(())
    }

    fn join(&mut self, at: UnixMs, thread: MessageId, agent: AgentId) -> anyhow::Result<()> {
        anyhow::ensure!(is_message(self, thread), "no message {}", thread.0.0);
        let said = self
            .open_table(MEMBERS)
            .get((thread.0.0, agent))
            .map(|joined| joined.value());
        if said == Some(true) {
            return Ok(());
        }
        let event = ChatEvent::Joined { thread, agent };
        let seq = append(self, at, event.clone());
        self.index_mail_event(seq, &event);
        Ok(())
    }

    fn join_from(
        &mut self,
        at: UnixMs,
        thread: MessageId,
        from: MessageId,
        agent: AgentId,
    ) -> anyhow::Result<()> {
        self.join(at, thread, agent)?;
        let mut said = Vec::new();
        let mut under = vec![thread];
        while let Some(message) = under.pop() {
            if message >= from
                && let Some(mail) = current_message(self, message)
                && mail.from == Address::User
                && !matches!(
                    mail.revision,
                    Revision::Deleted | Revision::TakenBack { .. }
                )
            {
                said.push(message);
            }
            under.extend(children_in(self, Some(message)));
        }
        said.sort_unstable();
        for message in said {
            self.deliver(agent, message);
        }
        Ok(())
    }

    fn leave(&mut self, at: UnixMs, thread: MessageId, agent: AgentId) -> anyhow::Result<()> {
        anyhow::ensure!(is_message(self, thread), "no message {}", thread.0.0);
        let said = self
            .open_table(MEMBERS)
            .get((thread.0.0, agent))
            .map(|joined| joined.value());
        if said == Some(false) {
            return Ok(());
        }
        let member_above = said.is_none() && {
            let above = parent_now(self, thread);
            members_under_write(self, above).contains(&agent)
        };
        if said.is_none() && !member_above {
            return Ok(());
        }
        let event = ChatEvent::Left { thread, agent };
        let seq = append(self, at, event.clone());
        self.index_mail_event(seq, &event);
        Ok(())
    }

    fn readers_under(&mut self, parent: MessageId) -> Vec<AgentId> {
        use super::StoreWrite as _;
        members_under_write(self, Some(parent))
            .into_iter()
            .filter(|agent| self.agent_head(*agent).is_some())
            .collect()
    }

    fn name(&mut self, at: UnixMs, thread: MessageId, name: String) -> anyhow::Result<()> {
        anyhow::ensure!(is_message(self, thread), "no message {}", thread.0.0);
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let now = self
            .open_table(NAMES)
            .get(thread.0.0)
            .map(|name| name.value())
            .unwrap_or_default();
        if now == name {
            return Ok(());
        }
        let event = ChatEvent::Named { thread, name };
        let seq = append(self, at, event.clone());
        self.index_mail_event(seq, &event);
        Ok(())
    }

    fn set_canvas(
        &mut self,
        at: UnixMs,
        thread: MessageId,
        canvas: Option<(AgentId, String)>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(is_message(self, thread), "no message {}", thread.0.0);
        let now = self.open_table(CANVASES).get(thread.0.0).map(|held| {
            let (agent, _, source) = held.value();
            (agent, source)
        });
        if now == canvas {
            return Ok(());
        }
        let agent = canvas.as_ref().map(|(agent, _)| *agent);
        let event = ChatEvent::Canvas { thread, agent };
        let seq = append(self, at, event.clone());
        self.index_mail_event(seq, &event);
        let mut canvases = self.open_table(CANVASES);
        match canvas {
            Some((agent, source)) => {
                canvases.insert(thread.0.0, (agent, seq.0, source));
            }
            None => {
                canvases.remove(thread.0.0);
            }
        }
        Ok(())
    }

    fn name_unnamed(
        &mut self,
        at: UnixMs,
        thread: MessageId,
        name: String,
    ) -> anyhow::Result<bool> {
        anyhow::ensure!(is_message(self, thread), "no message {}", thread.0.0);
        if self.open_table(NAMES).get(thread.0.0).is_some() || name.trim().is_empty() {
            return Ok(false);
        }
        self.name(at, thread, name)?;
        Ok(true)
    }

    fn set_label(&mut self, at: UnixMs, name: &LabelName, binding: Option<LabelBinding>) {
        if self.held_label(name) == binding {
            return;
        }
        let event = ChatEvent::Label {
            name: name.clone(),
            binding,
        };
        let seq = append(self, at, event.clone());
        self.index_mail_event(seq, &event);
    }

    fn rename_label(&mut self, at: UnixMs, from: &LabelName, to: &LabelName) -> anyhow::Result<()> {
        anyhow::ensure!(self.held_label(from).is_some(), "no label :{from}");
        if from == to {
            return Ok(());
        }
        anyhow::ensure!(self.held_label(to).is_none(), "the label :{to} exists");
        LabelName::parse(to.as_str()).map_err(anyhow::Error::msg)?;
        let event = ChatEvent::LabelRenamed {
            from: from.clone(),
            to: to.clone(),
        };
        let seq = append(self, at, event.clone());
        self.index_mail_event(seq, &event);
        Ok(())
    }

    fn tag(&mut self, at: UnixMs, thread: MessageId, labels: Vec<LabelName>) -> anyhow::Result<()> {
        anyhow::ensure!(is_message(self, thread), "no message {}", thread.0.0);
        anyhow::ensure!(
            parent_now(self, thread).is_none(),
            "#{} is no thread: labels go on a thread's first message",
            thread.0.0
        );
        let mut whole: Vec<LabelName> = Vec::with_capacity(labels.len());
        for label in labels {
            if !whole.contains(&label) {
                whole.push(label);
            }
        }
        if self.held_thread_labels(thread) == whole {
            return Ok(());
        }
        // A name from the wire is read back as it was written; one that
        // makes a label is a new name.
        for label in &whole {
            if self.held_label(label).is_none() {
                LabelName::parse(label.as_str()).map_err(anyhow::Error::msg)?;
            }
        }
        for label in &whole {
            if self.held_label(label).is_none() {
                self.set_label(at, label, Some(LabelBinding::Tag));
            }
        }
        let event = ChatEvent::Tagged {
            thread,
            labels: whole,
        };
        let seq = append(self, at, event.clone());
        self.index_mail_event(seq, &event);
        Ok(())
    }

    fn index_mail_event(&mut self, seq: ChatSeq, event: &ChatEvent) {
        match event {
            ChatEvent::Posted {
                parent,
                from,
                voice,
                ..
            } => {
                let receivers = recipients(*from, *voice, || members_under_write(self, *parent));
                if let Some(key) = stop_key(*from) {
                    self.open_table(STOPS).insert(key, seq.0);
                }
                self.open_table(PARENT).insert(seq.0, seq_of(*parent));
                self.open_table(CHILDREN)
                    .insert((seq_of(*parent), seq.0), ());
                let mut inbox = self.open_table(INBOX);
                for agent in receivers {
                    inbox.insert((agent, seq.0), ());
                }
            }
            ChatEvent::Reparented { message, parent } => {
                let was = self
                    .open_table(PARENT)
                    .get(message.0.0)
                    .expect("a moved message has a parent row")
                    .value();
                self.open_table(PARENT).insert(message.0.0, seq_of(*parent));
                let mut children = self.open_table(CHILDREN);
                children.remove((was, message.0.0));
                children.insert((seq_of(*parent), message.0.0), ());
            }
            ChatEvent::Joined { thread, agent } => {
                self.open_table(MEMBERS).insert((thread.0.0, *agent), true);
                index_first_join(self, *agent, *thread);
            }
            ChatEvent::Left { thread, agent } => {
                self.open_table(MEMBERS).insert((thread.0.0, *agent), false);
            }
            ChatEvent::Edited { message, .. }
            | ChatEvent::Revised { message, .. }
            | ChatEvent::TakenBack { message, .. }
            | ChatEvent::Recovered { message, .. }
            | ChatEvent::Deleted { message } => {
                self.open_table(REVISIONS).insert(message.0.0, seq.0);
            }
            ChatEvent::Label { name, binding } => self.index_label(name, binding.as_ref()),
            ChatEvent::LabelRenamed { from, to } => self.index_label_renamed(from, to),
            ChatEvent::Tagged { thread, labels } => self.index_tagged(*thread, labels),
            // Written by no host since labels replaced projects; the
            // migration that read them left labels behind.
            ChatEvent::Project { .. } | ChatEvent::Standing { .. } | ChatEvent::Retired { .. } => {}
            // Its source is no part of the log: `set_canvas` keeps it.
            ChatEvent::Canvas { .. } => {}
            ChatEvent::Named { thread, name } => {
                let mut names = self.open_table(NAMES);
                if name.is_empty() {
                    names.remove(thread.0.0);
                } else {
                    names.insert(thread.0.0, name.clone());
                }
            }
        }
    }
}

/// A stop's key in [`STOPS`]; none for a sender that is no stop.
fn stop_key(sender: Address) -> Option<(AgentId, u64, u8)> {
    let Address::System { agent, stop, since } = sender else {
        return None;
    };
    let stop = match stop {
        rho_agent_types::Stop::Failed => 0,
        rho_agent_types::Stop::Stuck => 1,
        rho_agent_types::Stop::Lost => 2,
    };
    Some((agent, since.0, stop))
}

/// Indexes every stop the log holds ([`STOPS`]), once, for a store from
/// before the index. Remove it with its format hop.
pub(crate) fn index_stops(write: &mut WriteTxn) {
    for record in log_in(write) {
        if let ChatEvent::Posted { from, .. } = record.event
            && let Some(key) = stop_key(from)
        {
            write.open_table(STOPS).insert(key, record.seq.0);
        }
    }
}

fn index_first_join(write: &mut WriteTxn, agent: AgentId, thread: MessageId) {
    let mut first = write.open_table(FIRST_THREAD);
    if first.get(agent).is_none() {
        first.insert(agent, thread.0.0);
    }
}
