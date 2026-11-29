//! The client's own copy of every host's mail as it stands, so a client
//! comes up knowing the mail without reading the log again, and asks a
//! host only for what came after. It keeps each message at its newest
//! version, not the records that made it: what the fold holds
//! ([`HostChat`]), written as each run of records is folded, in the same
//! transaction as how far the log was read. Beside it, what the user wrote
//! that no host has taken ([`crate::outbox`]) and what they are writing in
//! each thread.
//!
//! Writes go to a thread of their own, batched into one transaction each:
//! a frame never waits on a commit. Everything in the mail tables is a
//! copy the host still has, so a table whose shape changed is dropped and
//! read again from the host.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::mpsc;

use redb::{TableDefinition, TableHandle as _};
use rho_agent_types::{
    Address, AgentId, ChatEvent, ChatRecord, ChatSeq, ContentPart, EndpointId, Message, MessageId,
    Revision, Voice, content_text,
};
use rho_db::{RhoDb, Sen, SenValue};
use senax_encoder::{Decode, Encode};

use crate::ThreadId;
use crate::fold::{Facts, HostChat, Joins};
use crate::outbox::{Kept, Outgoing};

/// A host in a key: its iroh identity's bytes.
type Host = [u8; 32];

/// Every message of each host's log as it stands, deleted ones as their
/// mark, by the host and the message's id.
const MAIL: TableDefinition<(Host, u64), Sen<Message>> = TableDefinition::new("chat8_mail");
/// What the log says of a message beyond its words ([`Facts`]), for each
/// that has any.
const FACTS: TableDefinition<(Host, u64), Sen<Facts>> = TableDefinition::new("chat8_facts");
/// The threads each agent joined.
const JOINS: TableDefinition<(Host, AgentId), Sen<Joins>> = TableDefinition::new("chat8_joins");
/// What a version of a message said once it is not the one the message
/// shows, for a transcript's writing step that names it: by the host, the
/// message and the version.
const WRITTEN: TableDefinition<(Host, u64, u64), Sen<WrittenMail>> =
    TableDefinition::new("chat8_written");
/// How far this client read each host's log: what the mail tables hold.
const CURSOR: TableDefinition<Host, u64> = TableDefinition::new("chat8_cursor");
/// The copy older builds kept: each host's log, every record, and how far
/// they read it. Temporary: folded once into the mail as it stands when
/// the copy opens, until every device has run this build
/// (`temp-migration`).
const CHAT7_LOG: TableDefinition<(Host, u64), Sen<ChatRecord>> = TableDefinition::new("chat7_log");
const CHAT7_CURSOR: TableDefinition<Host, u64> = TableDefinition::new("chat7_cursor");
/// What the user wrote that no host has taken yet, by host and client id.
const OUTBOX: TableDefinition<(Host, u64), Sen<Outgoing>> = TableDefinition::new("chat3_outbox");
/// What the user is writing under each parent and has not sent, by host
/// and the parent's id (zero for a root). Sending moves it to the outbox.
const LAST_PROJECT: TableDefinition<(), (Host, u64)> = TableDefinition::new("chat_last_project_v1");
const DRAFTS: TableDefinition<(Host, u64), &str> = TableDefinition::new("chat3_draft");
/// The idea being written on this device ([`IdeaDraft`]); no row when none
/// is.
const IDEA: TableDefinition<(), Sen<IdeaDraft>> = TableDefinition::new("chat_idea_draft_v1");
/// Where the frame kept the idea draft before chat did. Temporary: moved
/// into [`IDEA`] when the copy opens, until every device has run this
/// build (`temp-migration`).
const FRAME_IDEA_V1: TableDefinition<(), (&str, &str)> =
    TableDefinition::new("gui_frame_idea_draft_v1");
const FRAME_IDEA_V2: TableDefinition<(), Sen<Option<IdeaDraft>>> =
    TableDefinition::new("gui_frame_idea_draft_v2");

/// The idea the user is writing (`chat.Write an idea`): its words and its
/// `to:` and `on:` lines as written, kept until it is sent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct IdeaDraft {
    /// The address of the project chosen on the `to:` line, while that
    /// line still names it.
    pub address: Option<String>,
    pub recipient: String,
    /// The `on:` line, when it overrides the project's runtime.
    pub runtime: Option<String>,
    /// The `in:` line, when it overrides the project's mode.
    #[senax(default)]
    pub mode: Option<String>,
    pub text: String,
}

/// What the copy holds when a client starts.
#[derive(Debug, Default, PartialEq)]
pub struct Loaded {
    /// Each host's cursor.
    pub cursors: Vec<(EndpointId, ChatSeq)>,
    pub outbox: Vec<(EndpointId, u64, Outgoing)>,
    pub last_project: Option<ThreadId>,
    pub drafts: Vec<(EndpointId, Option<MessageId>, String)>,
    pub idea: Option<IdeaDraft>,
}

enum Write {
    /// What a run of a host's log changed, and the cursor it moves to. One
    /// transaction, so the cursor never claims records that are not in.
    Folded {
        host: Host,
        through: ChatSeq,
        mail: Vec<Message>,
        facts: Vec<(MessageId, Facts)>,
        joins: Vec<(AgentId, Joins)>,
        written: Vec<((MessageId, ChatSeq), WrittenMail)>,
    },
    /// A host's log is not the one the copy holds: the copy starts over.
    Reset(Host),
    Outbox(Host, Kept, Option<MessageId>),
    Draft(Host, Option<MessageId>, String),
    Idea(Option<IdeaDraft>),
    Flush(mpsc::SyncSender<()>),
}

/// Opens a copied table, dropping it first if the file records it under
/// other key/value types: redb writes the Rust path of a value type into
/// the table, and everything in these is a copy the host still has.
fn open_or_rebuild<K, V>(write: &mut rho_db::WriteTxn, definition: TableDefinition<K, V>)
where
    K: redb::Key + 'static,
    V: redb::Value + 'static,
{
    if write.try_open_table(definition).is_none() {
        write.delete_table(definition.name());
        write.open_table(definition);
    }
}

pub struct Cache {
    db: RhoDb,
    /// Taken on drop: closing the channel is what tells the writer thread
    /// to finish, and the database file stays open until it has.
    sender: Option<mpsc::Sender<Write>>,
    writer: Option<std::thread::JoinHandle<()>>,
}

/// Whom the transcript should say these words reached, and the words at
/// the writing step, as its caption shows them: the first line, cut short.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct WrittenMail {
    pub audience: MailAudience,
    pub words: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum MailAudience {
    /// A message or a flash to the user.
    User,
    /// One agent's words to another.
    Agent,
    System,
}

impl WrittenMail {
    /// What a transcript's writing step says of it: `wrote to you: "…"`.
    pub fn caption(&self) -> String {
        let verb = match self.audience {
            MailAudience::System => "reported",
            MailAudience::User => "wrote to you",
            MailAudience::Agent => "wrote to an agent",
        };
        if self.words.is_empty() {
            verb.to_owned()
        } else {
            format!("{verb}: \"{}\"", self.words)
        }
    }

    pub(crate) fn from_content(from: Address, voice: Voice, content: &[ContentPart]) -> Self {
        let audience = match (from, voice) {
            (Address::System { .. } | Address::StartFailed, _) => MailAudience::System,
            (_, Voice::ToAgent(_)) => MailAudience::Agent,
            _ => MailAudience::User,
        };
        Self {
            audience,
            words: rho_agents_client::steps::preview(&content_text(content)),
        }
    }
}

impl Cache {
    /// The copy's tables in a database somebody else opened. Every other
    /// kind of client state is in there too, under its own names; this
    /// touches the copy's and nothing else.
    pub fn open_on(db: RhoDb) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let frame_idea = frame_idea_draft(&db);
        runtime.block_on(async {
            let mut write = db.write().await;
            open_or_rebuild(&mut write, MAIL);
            open_or_rebuild(&mut write, FACTS);
            open_or_rebuild(&mut write, JOINS);
            open_or_rebuild(&mut write, WRITTEN);
            open_or_rebuild(&mut write, CURSOR);
            write.open_table(OUTBOX);
            write.open_table(DRAFTS);
            write.open_table(LAST_PROJECT);
            let mut idea = write.open_table(IDEA);
            if let Some(draft) = frame_idea
                && idea.get(()).is_none()
            {
                idea.insert((), SenValue::borrowed(&draft));
            }
            drop(idea);
            write.delete_table(FRAME_IDEA_V1.name());
            write.delete_table(FRAME_IDEA_V2.name());
            write.commit();
        });
        let (sender, receiver) = mpsc::channel();
        let writer_db = db.clone();
        let handle = std::thread::Builder::new()
            .name("rho-chat-cache".into())
            .spawn(move || writer(writer_db, receiver))?;
        Ok(Self {
            db,
            sender: Some(sender),
            writer: Some(handle),
        })
    }

    pub fn load(&self) -> Loaded {
        let read = self.db.read();
        let mut cursors: BTreeMap<Host, u64> = read
            .open_table(CURSOR)
            .iter()
            .map(|(host, cursor)| (host.value(), cursor.value()))
            .collect();
        // An older build's copy is folded in when the mail is read
        // ([`chat7_read`]); how far it read stands until then.
        if read.has_table(CHAT7_LOG.name()) && read.has_table(CHAT7_CURSOR.name()) {
            cursors.extend(
                read.open_table(CHAT7_CURSOR)
                    .iter()
                    .map(|(host, cursor)| (host.value(), cursor.value())),
            );
        }
        Loaded {
            cursors: cursors
                .into_iter()
                .map(|(host, cursor)| (EndpointId(host), ChatSeq(cursor)))
                .collect(),
            outbox: read
                .open_table(OUTBOX)
                .iter()
                .map(|(key, value)| {
                    let (host, id) = key.value();
                    (EndpointId(host), id, value.value().into_owned())
                })
                .collect(),
            last_project: read.open_table(LAST_PROJECT).get(()).map(|row| {
                let (host, message) = row.value();
                ThreadId {
                    host: EndpointId(host),
                    message: MessageId(ChatSeq(message)),
                }
            }),
            drafts: read
                .open_table(DRAFTS)
                .iter()
                .map(|(key, value)| {
                    let (host, parent) = key.value();
                    (
                        EndpointId(host),
                        parent_of(parent),
                        value.value().to_owned(),
                    )
                })
                .collect(),
            idea: read
                .open_table(IDEA)
                .get(())
                .map(|row| row.value().into_owned()),
        }
    }

    /// What the versions in `writes` said that their messages no longer
    /// show ([`WRITTEN`]).
    pub(crate) fn written_mail(
        &self,
        host: EndpointId,
        writes: &HashSet<(MessageId, ChatSeq)>,
    ) -> HashMap<(MessageId, ChatSeq), WrittenMail> {
        if writes.is_empty() {
            return HashMap::new();
        }
        self.flush();
        let written = self.db.read().open_table(WRITTEN);
        writes
            .iter()
            .filter_map(|&(message, version)| {
                let row = written.get((host.0, message.0.0, version.0))?;
                Some(((message, version), row.value().into_owned()))
            })
            .collect()
    }

    /// The user's own words for one host: what waits unsent, by client
    /// id, and the drafts by parent.
    #[allow(clippy::type_complexity)]
    pub fn load_host(
        &self,
        host: EndpointId,
    ) -> (Vec<(u64, Outgoing)>, Vec<(Option<MessageId>, String)>) {
        let read = self.db.read();
        let outbox = read
            .open_table(OUTBOX)
            .range((host.0, 0)..=(host.0, u64::MAX))
            .map(|(key, value)| (key.value().1, value.value().into_owned()))
            .collect();
        let drafts = read
            .open_table(DRAFTS)
            .range((host.0, 0)..=(host.0, u64::MAX))
            .map(|(key, value)| (parent_of(key.value().1), value.value().to_owned()))
            .collect();
        (outbox, drafts)
    }

    /// Tells `chat`, `host`'s mail as this client holds it, each of
    /// `records`, and writes what they changed: each message, fact and
    /// join a record names, as `chat` holds it after the run, and the words
    /// of each version a record put out of sight.
    pub fn fold(&self, host: EndpointId, chat: &mut HostChat, records: &[ChatRecord]) {
        if let Some(folded) = folded(host.0, chat, records) {
            self.send(folded);
        }
    }

    pub fn reset(&self, host: EndpointId) {
        self.send(Write::Reset(host.0));
    }

    pub fn write_outbox(&self, host: EndpointId, kept: Kept, project: Option<MessageId>) {
        self.send(Write::Outbox(host.0, kept, project));
    }

    /// A draft as it stands; empty drops it.
    pub fn write_draft(&self, host: EndpointId, parent: Option<MessageId>, text: String) {
        self.send(Write::Draft(host.0, parent, text));
    }

    /// The idea as it stands; `None` once it is sent or cleared.
    pub fn write_idea(&self, draft: Option<IdeaDraft>) {
        self.send(Write::Idea(draft));
    }

    /// Waits until everything sent so far is committed.
    pub fn flush(&self) {
        let (done, wait) = mpsc::sync_channel(1);
        self.send(Write::Flush(done));
        let _ = wait.recv();
    }

    fn send(&self, write: Write) {
        if let Some(sender) = &self.sender {
            let _ = sender.send(write);
        }
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        drop(self.sender.take());
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn parent_key(parent: Option<MessageId>) -> u64 {
    parent.map_or(0, |parent| parent.0.0)
}

fn parent_of(key: u64) -> Option<MessageId> {
    (key != 0).then_some(MessageId(ChatSeq(key)))
}

fn writer(db: RhoDb, receiver: mpsc::Receiver<Write>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("build mail cache runtime");
    // Everything queued goes in one transaction: a catch-up arrives as
    // many pages faster than each can commit on its own.
    while let Ok(first) = receiver.recv() {
        let mut batch = vec![first];
        while let Ok(next) = receiver.try_recv() {
            batch.push(next);
        }
        let mut flushed = Vec::new();
        runtime.block_on(async {
            let mut transaction = db.write().await;
            for write in batch {
                apply(&mut transaction, write, &mut flushed);
            }
            transaction.commit();
        });
        for done in flushed {
            let _ = done.send(());
        }
    }
}

fn apply(
    transaction: &mut rho_db::WriteTxn,
    write: Write,
    flushed: &mut Vec<mpsc::SyncSender<()>>,
) {
    match write {
        Write::Folded {
            host,
            through,
            mail,
            facts,
            joins,
            written,
        } => {
            let mut table = transaction.open_table(MAIL);
            for mail in &mail {
                table.insert((host, mail.id.0.0), SenValue::borrowed(mail));
            }
            drop(table);
            let mut table = transaction.open_table(FACTS);
            for (id, facts) in &facts {
                match *facts == Facts::default() {
                    true => table.remove((host, id.0.0)),
                    false => table.insert((host, id.0.0), SenValue::borrowed(facts)),
                };
            }
            drop(table);
            let mut table = transaction.open_table(JOINS);
            for (agent, joins) in &joins {
                table.insert((host, *agent), SenValue::borrowed(joins));
            }
            drop(table);
            let mut table = transaction.open_table(WRITTEN);
            for ((message, version), words) in &written {
                table.insert((host, message.0.0, version.0), SenValue::borrowed(words));
            }
            drop(table);
            let mut cursor = transaction.open_table(CURSOR);
            let held = cursor.get(host).map_or(0, |held| held.value());
            cursor.insert(host, held.max(through.0));
        }
        Write::Reset(host) => {
            let mut table = transaction.open_table(MAIL);
            let held: Vec<u64> = table
                .range((host, 0)..=(host, u64::MAX))
                .map(|(key, _)| key.value().1)
                .collect();
            for id in held {
                table.remove((host, id));
            }
            drop(table);
            let mut table = transaction.open_table(FACTS);
            let held: Vec<u64> = table
                .range((host, 0)..=(host, u64::MAX))
                .map(|(key, _)| key.value().1)
                .collect();
            for id in held {
                table.remove((host, id));
            }
            drop(table);
            let mut table = transaction.open_table(JOINS);
            let held: Vec<AgentId> = table
                .range((host, AgentId::MIN)..=(host, AgentId::MAX))
                .map(|(key, _)| key.value().1)
                .collect();
            for agent in held {
                table.remove((host, agent));
            }
            drop(table);
            let mut table = transaction.open_table(WRITTEN);
            let held: Vec<(u64, u64)> = table
                .range((host, 0, 0)..=(host, u64::MAX, u64::MAX))
                .map(|(key, _)| {
                    let (_, message, version) = key.value();
                    (message, version)
                })
                .collect();
            for (message, version) in held {
                table.remove((host, message, version));
            }
            drop(table);
            transaction.open_table(CURSOR).remove(host);
        }
        Write::Outbox(host, Kept::Put(id, outgoing), project) => {
            transaction
                .open_table(OUTBOX)
                .insert((host, id), SenValue::borrowed(&outgoing));
            if let Some(project) = project {
                transaction
                    .open_table(LAST_PROJECT)
                    .insert((), (host, project.0.0));
            }
        }
        Write::Outbox(host, Kept::Gone(id), _) => {
            transaction.open_table(OUTBOX).remove((host, id));
        }
        Write::Draft(host, parent, text) => {
            let mut drafts = transaction.open_table(DRAFTS);
            let key = (host, parent_key(parent));
            if text.is_empty() {
                drafts.remove(key);
            } else {
                drafts.insert(key, text.as_str());
            }
        }
        Write::Idea(Some(draft)) => {
            transaction
                .open_table(IDEA)
                .insert((), SenValue::borrowed(&draft));
        }
        Write::Idea(None) => {
            transaction.open_table(IDEA).remove(());
        }
        Write::Flush(done) => flushed.push(done),
    }
}

/// The unsent idea the frame kept, if this device has not yet moved it. A
/// written `gui_frame_idea_draft_v2`, even an empty one, replaced v1.
fn frame_idea_draft(db: &RhoDb) -> Option<IdeaDraft> {
    let read = db.read();
    if read.has_table(FRAME_IDEA_V2.name()) {
        return read.open_table(FRAME_IDEA_V2).get(())?.value().into_owned();
    }
    if !read.has_table(FRAME_IDEA_V1.name()) {
        return None;
    }
    let table = read.open_table(FRAME_IDEA_V1);
    let row = table.get(())?;
    let (address, text) = row.value();
    Some(IdeaDraft {
        address: Some(address.to_owned()),
        text: text.to_owned(),
        ..IdeaDraft::default()
    })
}

/// Tells `chat`, `host`'s mail, each of `records`, and says what they
/// changed for the copy to write ([`Cache::fold`]).
fn folded(host: Host, chat: &mut HostChat, records: &[ChatRecord]) -> Option<Write> {
    let last = records.last()?;
    let mut mail = BTreeSet::new();
    let mut facts = BTreeSet::new();
    let mut joins = BTreeSet::new();
    let mut written = Vec::new();
    for record in records {
        written.extend(put_away(chat, record));
        chat.tell(record);
        match &record.event {
            ChatEvent::Posted { .. } => {
                mail.insert(MessageId(record.seq));
            }
            ChatEvent::Reparented { message, .. }
            | ChatEvent::Edited { message, .. }
            | ChatEvent::Revised { message, .. }
            | ChatEvent::TakenBack { message, .. }
            | ChatEvent::Recovered { message, .. }
            | ChatEvent::Deleted { message } => {
                mail.insert(*message);
            }
            ChatEvent::Project { project, .. }
            | ChatEvent::Standing { project, .. }
            | ChatEvent::Retired { project } => {
                facts.insert(project.0);
            }
            ChatEvent::Named { thread, .. } | ChatEvent::Left { thread, .. } => {
                facts.insert(*thread);
            }
            ChatEvent::Joined { thread, agent } => {
                facts.insert(*thread);
                joins.insert(*agent);
            }
        }
    }
    Some(Write::Folded {
        host,
        through: last.seq,
        mail: mail
            .into_iter()
            .filter_map(|id| chat.message(id).cloned())
            .collect(),
        facts: facts.into_iter().map(|id| (id, chat.facts(id))).collect(),
        joins: joins
            .into_iter()
            .filter_map(|agent| Some((agent, chat.joins_of(agent)?)))
            .collect(),
        written,
    })
}

/// Each host's mail from an older build's copy, the log itself: folded
/// once, written as the mail as it stands with how far it was read, and
/// the log dropped, in one transaction. `None` when there is none.
/// Temporary, with [`CHAT7_LOG`].
pub(crate) fn chat7_read(db: &RhoDb) -> Option<HashMap<EndpointId, HostChat>> {
    let read = db.read();
    if !read.has_table(CHAT7_LOG.name()) || !read.has_table(CHAT7_CURSOR.name()) {
        return None;
    }
    let log = read.open_table(CHAT7_LOG);
    let mut chats = HashMap::new();
    let mut writes = Vec::new();
    for (host, cursor) in read.open_table(CHAT7_CURSOR).iter() {
        let host = host.value();
        let records: Vec<ChatRecord> = log
            .range((host, 0)..=(host, u64::MAX))
            .map(|(_, record)| record.value().into_owned())
            .collect();
        let mut chat = HostChat::default();
        writes.push((host, folded(host, &mut chat, &records), cursor.value()));
        chats.insert(EndpointId(host), chat);
    }
    drop((log, read));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("build the mail copy's runtime");
    runtime.block_on(async {
        let mut write = db.write().await;
        for (host, folded, cursor) in writes {
            apply(&mut write, Write::Reset(host), &mut Vec::new());
            if let Some(folded) = folded {
                apply(&mut write, folded, &mut Vec::new());
            }
            write.open_table(CURSOR).insert(host, cursor);
        }
        write.delete_table(CHAT7_LOG.name());
        write.delete_table(CHAT7_CURSOR.name());
        write.commit();
    });
    Some(chats)
}

/// Whether `version` is what `mail` shows now: a write of it reads its
/// words off the mail.
fn shows(mail: &Message, version: Option<ChatSeq>) -> bool {
    match mail.revision {
        Revision::Original => version.unwrap_or(mail.id.0) == mail.id.0,
        Revision::Edited { seq, .. } | Revision::Recovered { seq, .. } => version == Some(seq),
        Revision::TakenBack { .. } | Revision::Deleted => false,
    }
}

/// The words of each version `record` puts out of sight, for [`WRITTEN`]:
/// the version `chat` shows of the mail it revises, when it shows another
/// or none after, and an old edit's own words, which no version names.
fn put_away(chat: &HostChat, record: &ChatRecord) -> Vec<((MessageId, ChatSeq), WrittenMail)> {
    let mut away = Vec::new();
    let (ChatEvent::Edited { message, .. }
    | ChatEvent::Revised { message, .. }
    | ChatEvent::TakenBack { message, .. }
    | ChatEvent::Recovered { message, .. }
    | ChatEvent::Deleted { message }) = &record.event
    else {
        return away;
    };
    let Some(mail) = chat.message(*message).filter(|_| record.seq > chat.head) else {
        return away;
    };
    let mut after = mail.clone();
    after.apply_revision(record);
    let (version, _) = mail.version();
    // A version taken back was put away when it was.
    if shows(mail, Some(version)) && !shows(&after, Some(version)) {
        let words = WrittenMail::from_content(mail.from, mail.voice, &mail.content);
        away.push(((*message, version), words));
    }
    if let ChatEvent::Edited { content, .. } = &record.event {
        let words = WrittenMail::from_content(mail.from, mail.voice, content);
        away.push(((*message, record.seq), words));
    }
    away
}

/// What each write in `writes` said, and to whom: the words as `log`
/// holds them now when the write is the message's current version, else
/// as the copy kept that version. A write the copy has no words for is
/// left out.
pub fn written_mail(
    log: &HostChat,
    cache: &Cache,
    endpoint: EndpointId,
    writes: &HashSet<(MessageId, Option<ChatSeq>)>,
) -> HashMap<(MessageId, Option<ChatSeq>), WrittenMail> {
    let mut result = HashMap::new();
    let mut historical = HashSet::new();
    for &(id, version) in writes {
        let Some(mail) = log.message(id) else {
            continue;
        };
        if shows(mail, version) {
            result.insert(
                (id, version),
                WrittenMail::from_content(mail.from, mail.voice, &mail.content),
            );
        } else if let Some(version) = version {
            historical.insert((id, version));
        }
    }
    result.extend(
        cache
            .written_mail(endpoint, &historical)
            .into_iter()
            .map(|((id, version), written)| ((id, Some(version)), written)),
    );
    result
}

/// `host`'s mail as the copy in `db` holds it, read through `head`.
pub(crate) fn read_mail(db: &RhoDb, host: EndpointId, head: ChatSeq) -> HostChat {
    let read = db.read();
    let mail = read.open_table(MAIL);
    let facts = read.open_table(FACTS);
    let joins = read.open_table(JOINS);
    HostChat::from_heads(
        head,
        mail.range((host.0, 0)..=(host.0, u64::MAX))
            .map(|(_, mail)| mail.value().into_owned()),
        facts
            .range((host.0, 0)..=(host.0, u64::MAX))
            .map(|(key, facts)| {
                (
                    MessageId(ChatSeq(key.value().1)),
                    facts.value().into_owned(),
                )
            }),
        joins
            .range((host.0, AgentId::MIN)..=(host.0, AgentId::MAX))
            .map(|(key, joins)| (key.value().1, joins.value().into_owned())),
    )
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{Address, ChatEvent, ContentPart, UnixMs};

    use super::*;

    fn record(seq: u64) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq),
            event: ChatEvent::Posted {
                parent: None,
                retry_of: None,
                thread_reply: None,
                from: Address::User,
                voice: rho_agent_types::Voice::Message,
                content: vec![ContentPart::Text {
                    text: format!("m{seq}"),
                }],
            },
        }
    }

    const H1: EndpointId = EndpointId([1; 32]);
    const H2: EndpointId = EndpointId([2; 32]);

    fn open() -> (tempfile::TempDir, rho_db::RhoDb, Cache) {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let cache = Cache::open_on(db.clone()).unwrap();
        (dir, db, cache)
    }

    fn text(words: &str) -> Vec<ContentPart> {
        vec![ContentPart::Text { text: words.into() }]
    }

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &rho_agent_types::AgentIdDomain(0)).unwrap()
    }

    /// A writing step reads the words of the version it names: off the
    /// mail while it shows them, and from the copy once a revision, a
    /// take-back or a deletion put them away. An old edit's step reads
    /// the edit's own words, even when edits share a clock tick.
    #[test]
    fn a_writing_step_reads_the_words_of_its_version() {
        let (_dir, _db, cache) = open();
        let id = |seq| MessageId(ChatSeq(seq));
        let at = |seq, event| ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(31),
            event,
        };
        let mut chat = HostChat::default();
        cache.fold(
            H1,
            &mut chat,
            &[
                record(12),
                record(13),
                at(
                    15,
                    ChatEvent::Edited {
                        message: id(12),
                        content: text("first edit"),
                    },
                ),
                at(
                    16,
                    ChatEvent::Edited {
                        message: id(12),
                        content: text("same clock, different words"),
                    },
                ),
                at(
                    17,
                    ChatEvent::Edited {
                        message: id(13),
                        content: text("different mail"),
                    },
                ),
                // 13 is revised twice, then taken back; 1 is posted and
                // deleted.
                at(
                    18,
                    ChatEvent::Revised {
                        message: id(13),
                        author: agent(1),
                        content: text("revised once"),
                    },
                ),
                at(
                    19,
                    ChatEvent::Revised {
                        message: id(13),
                        author: agent(1),
                        content: text("revised twice"),
                    },
                ),
                at(
                    20,
                    ChatEvent::TakenBack {
                        message: id(13),
                        version: ChatSeq(19),
                        author: agent(1),
                    },
                ),
                record(21),
                at(22, ChatEvent::Deleted { message: id(21) }),
                // Deleted again: the words it had are not lost.
                at(23, ChatEvent::Deleted { message: id(21) }),
            ],
        );
        let writes = HashSet::from([
            (id(12), None),
            (id(12), Some(ChatSeq(12))),
            (id(12), Some(ChatSeq(15))),
            (id(12), Some(ChatSeq(17))),
            (id(13), Some(ChatSeq(13))),
            (id(13), Some(ChatSeq(17))),
            (id(13), Some(ChatSeq(18))),
            (id(13), Some(ChatSeq(19))),
            (id(21), Some(ChatSeq(21))),
            (id(21), None),
        ]);
        let found = written_mail(&chat, &cache, H1, &writes);
        let words = |message, version: Option<u64>| {
            found
                .get(&(id(message), version.map(ChatSeq)))
                .map(|written| written.words.as_str())
        };
        assert_eq!(
            words(12, None),
            None,
            "a step of an edited mail names its version"
        );
        assert_eq!(words(12, Some(12)), Some("same clock, different words"));
        assert_eq!(words(12, Some(15)), Some("first edit"));
        assert_eq!(words(12, Some(17)), None, "another mail's edit");
        assert_eq!(words(13, Some(13)), Some("different mail"));
        assert_eq!(words(13, Some(17)), Some("different mail"));
        assert_eq!(words(13, Some(18)), Some("revised once"));
        assert_eq!(words(13, Some(19)), Some("revised twice"));
        assert_eq!(words(21, Some(21)), Some("m21"));
        assert_eq!(words(21, None), None, "a step that names no version");
        assert!(written_mail(&HostChat::default(), &cache, H2, &writes).is_empty());
    }

    /// An older build's copy, the log itself, is folded once into the
    /// mail as it stands when the mail is read: the forest and how far it
    /// was read are what the log folds to, nothing is read from a host
    /// again, and unsent mail and drafts stay where they are.
    #[test]
    fn an_older_copy_of_the_log_opens_as_the_forest_it_folds_to() {
        let mut dice = Dice(0x2545_f491_4f6c_dd1d);
        for round in 0..10 {
            let length = 20 + dice.roll(140);
            let log = random_log(&mut dice, length);
            let dir = tempfile::tempdir().unwrap();
            let db = rho_db::client::open(dir.path()).unwrap();
            let outgoing = Outgoing {
                at: UnixMs(3),
                parent: Some(MessageId(ChatSeq(2))),
                failed_start: None,
                settles: None,
                content: text("unsent"),
                delivery: crate::outbox::Delivery::Idea,
                runtime: None,
                mode: None,
                state: crate::outbox::OutgoingState::Queued,
            };
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(async {
                    let mut write = db.write().await;
                    let mut chat7 = write.open_table(CHAT7_LOG);
                    for record in &log {
                        chat7.insert((H1.0, record.seq.0), SenValue::borrowed(record));
                    }
                    chat7.insert((H2.0, 2), SenValue::borrowed(&record(2)));
                    drop(chat7);
                    let mut cursor = write.open_table(CHAT7_CURSOR);
                    cursor.insert(H1.0, length);
                    cursor.insert(H2.0, 2);
                    drop(cursor);
                    write
                        .open_table(OUTBOX)
                        .insert((H1.0, 17), SenValue::borrowed(&outgoing));
                    write
                        .open_table(DRAFTS)
                        .insert((H2.0, 8), "keep this draft");
                    write.commit();
                });
            let cache = Cache::open_on(db.clone()).unwrap();
            let mut loaded = cache.load();
            loaded.cursors.sort();
            assert_eq!(
                loaded.cursors,
                [(H1, ChatSeq(length)), (H2, ChatSeq(2))],
                "round {round}: hosts attach from where the log was read"
            );
            let (replayed, versions) = replayed(&log);
            let chats = chat7_read(&db).unwrap();
            assert_eq!(
                chats[&H1].clone().untouched(),
                replayed.clone().untouched(),
                "round {round}"
            );
            let mut cursors = cache.load().cursors;
            cursors.sort();
            assert_eq!(cursors, loaded.cursors, "round {round}");
            assert!(chat7_read(&db).is_none(), "folded once");
            assert!(!db.read().has_table(CHAT7_LOG.name()));
            assert!(!db.read().has_table(CHAT7_CURSOR.name()));
            assert_eq!(loaded.outbox, [(H1, 17, outgoing)]);
            assert_eq!(
                loaded.drafts,
                [(H2, Some(MessageId(ChatSeq(8))), "keep this draft".into())]
            );
            let read = read_mail(&db, H1, ChatSeq(length));
            assert_eq!(
                read.clone().untouched(),
                replayed.untouched(),
                "round {round}"
            );
            let found = written_mail(&read, &cache, H1, &steps(&versions));
            for ((message, version), words) in &versions {
                assert_eq!(
                    found.get(&(*message, Some(*version))),
                    Some(words),
                    "round {round}: {message:?} at {version:?}"
                );
            }
            let other = read_mail(&db, H2, ChatSeq(2));
            assert_eq!(
                other.messages().map(|mail| mail.id.0.0).collect::<Vec<_>>(),
                [2]
            );
            drop(cache);
            // Opened again: there is nothing to fold.
            let cache = Cache::open_on(db.clone()).unwrap();
            assert_eq!(cache.load().cursors.len(), 2);
            assert_eq!(
                read_mail(&db, H1, ChatSeq(length)).untouched(),
                read.untouched()
            );
        }
    }

    /// The idea draft the frame kept moves into the copy once, as written.
    /// An empty v2 row means the user sent the idea, so the v1 draft it
    /// replaced never comes back.
    #[test]
    fn the_frames_unsent_idea_moves_into_the_copy_once() {
        let written = IdeaDraft {
            address: Some("thread:lab/1".into()),
            recipient: "tide@lab".into(),
            runtime: Some("sol-high".into()),
            mode: None,
            text: "Check the tide\nand the moon".into(),
        };
        let v1_only = IdeaDraft {
            address: Some("thread:lab/9".into()),
            text: "An older thought".into(),
            ..IdeaDraft::default()
        };
        for (v2, expected) in [
            (Some(Some(written.clone())), Some(written.clone())),
            (Some(None), None),
            (None, Some(v1_only.clone())),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let db = rho_db::client::open(dir.path()).unwrap();
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(async {
                    let mut write = db.write().await;
                    write
                        .open_table(FRAME_IDEA_V1)
                        .insert((), ("thread:lab/9", "An older thought"));
                    if let Some(v2) = &v2 {
                        write
                            .open_table(FRAME_IDEA_V2)
                            .insert((), SenValue::borrowed(v2));
                    }
                    write.commit();
                });
            let cache = Cache::open_on(db.clone()).unwrap();
            assert_eq!(cache.load().idea, expected, "{v2:?}");
            let read = db.read();
            assert!(!read.has_table(FRAME_IDEA_V1.name()));
            assert!(!read.has_table(FRAME_IDEA_V2.name()));
            drop(read);
            // What is written after the move is what the next start reads.
            cache.write_idea(None);
            drop(cache);
            assert_eq!(Cache::open_on(db).unwrap().load().idea, None);
        }
    }

    /// The mail, cursor, outbox and drafts come back as written; a reset
    /// drops one host's mail and cursor and leaves the other's.
    #[test]
    fn the_copy_reads_back_what_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let cache = Cache::open_on(db.clone()).unwrap();
        let (mut one, mut two) = (HostChat::default(), HostChat::default());
        cache.fold(H1, &mut one, &[record(1), record(2)]);
        cache.fold(H2, &mut two, &[record(1)]);
        cache.fold(H1, &mut one, &[record(3)]);
        let outgoing = Outgoing {
            at: UnixMs(5),
            parent: Some(MessageId(ChatSeq(2))),
            failed_start: Some(MessageId(ChatSeq(1))),
            settles: None,
            content: vec![ContentPart::Text { text: "hi".into() }],
            delivery: crate::outbox::Delivery::Retry,
            runtime: None,
            mode: None,
            state: crate::outbox::OutgoingState::Refused {
                reason: "target was removed".into(),
            },
        };
        cache.write_outbox(
            H1,
            Kept::Put(7, outgoing.clone()),
            Some(MessageId(ChatSeq(23))),
        );
        cache.write_outbox(H1, Kept::Put(8, outgoing.clone()), None);
        cache.write_outbox(H1, Kept::Gone(8), None);
        cache.write_draft(H1, None, "a root".into());
        cache.write_draft(H1, Some(MessageId(ChatSeq(2))), "under two".into());
        cache.write_draft(H1, Some(MessageId(ChatSeq(2))), String::new());
        let idea = IdeaDraft {
            address: None,
            recipient: "tide@".into(),
            runtime: Some("sol-high".into()),
            mode: Some("new".into()),
            text: "Check the tide".into(),
        };
        cache.write_idea(Some(idea.clone()));
        cache.flush();

        let loaded = cache.load();
        assert_eq!(loaded.idea, Some(idea), "an idea with no project yet");
        let mut cursors = loaded.cursors.clone();
        cursors.sort();
        assert_eq!(cursors, [(H1, ChatSeq(3)), (H2, ChatSeq(1))]);
        assert_eq!(loaded.outbox, [(H1, 7, outgoing.clone())]);
        assert!(
            crate::outbox::Outbox::load(loaded.outbox)
                .next(H1)
                .is_none(),
            "restarting must not retry a refusal",
        );
        assert_eq!(
            loaded.last_project,
            Some(ThreadId {
                host: H1,
                message: MessageId(ChatSeq(23))
            })
        );
        assert_eq!(loaded.drafts, [(H1, None, "a root".to_owned())]);
        assert_eq!(
            cache.load_host(H1),
            (vec![(7, outgoing)], vec![(None, "a root".to_owned())])
        );
        assert_eq!(cache.load_host(H2), (Vec::new(), Vec::new()));
        let ids = |chat: HostChat| chat.messages().map(|mail| mail.id.0.0).collect::<Vec<_>>();
        assert_eq!(ids(read_mail(&db, H1, ChatSeq(3))), [1, 2, 3]);

        cache.reset(H1);
        cache.flush();
        assert!(ids(read_mail(&db, H1, ChatSeq(3))).is_empty());
        assert_eq!(cache.load().cursors, [(H2, ChatSeq(1))]);
        assert_eq!(ids(read_mail(&db, H2, ChatSeq(1))), [1]);
        drop(cache);
        // Opened again on the same file: the tables are the same shape, so
        // nothing is dropped.
        let _cache = Cache::open_on(db.clone()).unwrap();
        assert_eq!(ids(read_mail(&db, H2, ChatSeq(1))), [1]);
    }
    /// A small random source, the same on every run.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % sides
        }
    }

    /// A log of every kind of record, on messages that are there and
    /// some that are not: posts in every voice, moves, edits, revisions,
    /// take-backs, recoveries, deletions, names, projects and members.
    fn random_log(dice: &mut Dice, length: u64) -> Vec<ChatRecord> {
        let mut log = Vec::new();
        for seq in 1..=length {
            // Mostly one of the messages before, sometimes one that is not.
            let some = |dice: &mut Dice| MessageId(ChatSeq(1 + dice.roll(seq + 1)));
            let party = |dice: &mut Dice| agent(1 + dice.roll(3));
            let event = match dice.roll(16) {
                0..=4 => {
                    // Under something before it: a log has no loops.
                    let parent = match dice.roll(4) {
                        _ if seq == 1 => None,
                        0 => None,
                        _ => Some(MessageId(ChatSeq(1 + dice.roll(seq - 1)))),
                    };
                    let from = match dice.roll(4) {
                        0 => Address::User,
                        1 => Address::System {
                            agent: party(dice),
                            stop: rho_agent_types::Stop::Stuck,
                            since: UnixMs(seq),
                        },
                        _ => Address::Agent(party(dice)),
                    };
                    let voice = match dice.roll(4) {
                        0 => Voice::Flash,
                        1 => Voice::ToAgent(party(dice)),
                        _ => Voice::Message,
                    };
                    ChatEvent::Posted {
                        parent,
                        retry_of: None,
                        thread_reply: None,
                        from,
                        voice,
                        content: text(&format!("words {seq}\nmore")),
                    }
                }
                5 => ChatEvent::Reparented {
                    message: some(dice),
                    parent: (dice.roll(3) != 0).then(|| some(dice)),
                },
                6 => ChatEvent::Edited {
                    message: some(dice),
                    content: text(&format!("edited at {seq}")),
                },
                7 => ChatEvent::Revised {
                    message: some(dice),
                    author: party(dice),
                    content: text(&format!("revised at {seq}")),
                },
                8 => ChatEvent::TakenBack {
                    message: some(dice),
                    version: ChatSeq(dice.roll(seq)),
                    author: party(dice),
                },
                9 => ChatEvent::Recovered {
                    message: some(dice),
                    content: text(&format!("back at {seq}")),
                },
                10 => ChatEvent::Deleted {
                    message: some(dice),
                },
                11 => ChatEvent::Named {
                    thread: some(dice),
                    name: match dice.roll(3) {
                        0 => String::new(),
                        _ => format!("name {seq}\nsecond line"),
                    },
                },
                12 => ChatEvent::Project {
                    project: rho_agent_types::ProjectId(some(dice)),
                    config: rho_agent_types::ProjectConfig {
                        place: rho_agent_types::ProjectPlace::parse("~/src/tide").unwrap(),
                        mode: rho_agent_types::ProjectMode::One,
                        runtime: rho_agent_types::RuntimeLabel::default(),
                    },
                },
                13 => match dice.roll(3) {
                    0 => ChatEvent::Retired {
                        project: rho_agent_types::ProjectId(some(dice)),
                    },
                    _ => ChatEvent::Standing {
                        project: rho_agent_types::ProjectId(some(dice)),
                        agent: (dice.roll(3) != 0).then(|| party(dice)),
                    },
                },
                14 => ChatEvent::Joined {
                    thread: some(dice),
                    agent: party(dice),
                },
                _ => ChatEvent::Left {
                    thread: some(dice),
                    agent: party(dice),
                },
            };
            log.push(ChatRecord {
                seq: ChatSeq(seq),
                at: UnixMs(1000 + seq),
                event,
            });
        }
        log
    }

    /// The mail the copy kept, read back without the log, is the forest
    /// the log folds to, however the log came in runs and whatever was in
    /// it; and a writing step finds the words of every version it could
    /// name, as they were when it was the newest.
    #[test]
    fn the_mail_read_back_is_what_the_log_folds_to() {
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
        for round in 0..60 {
            let length = 20 + dice.roll(140);
            let log = random_log(&mut dice, length);
            let (_dir, db, cache) = open();
            let mut kept = HostChat::default();
            let mut at = 0;
            while at < log.len() {
                let run = (1 + dice.roll(12) as usize).min(log.len() - at);
                cache.fold(H1, &mut kept, &log[at..at + run]);
                at += run;
            }
            let (replayed, versions) = replayed(&log);
            cache.flush();
            let head = cache.load().cursors[0].1;
            assert_eq!(head, ChatSeq(log.len() as u64), "round {round}");
            let read = read_mail(&db, H1, head);
            assert_eq!(
                read.clone().untouched(),
                replayed.clone().untouched(),
                "round {round}"
            );
            assert_eq!(
                kept.untouched(),
                replayed.clone().untouched(),
                "round {round}"
            );
            let found = written_mail(&read, &cache, H1, &steps(&versions));
            for ((message, version), words) in &versions {
                assert_eq!(
                    found.get(&(*message, Some(*version))),
                    Some(words),
                    "round {round}: {message:?} at {version:?}"
                );
            }
        }
    }

    /// `log` folded, and every version each message showed on the way,
    /// with its words then, and each old edit's own words.
    fn replayed(log: &[ChatRecord]) -> (HostChat, HashMap<(MessageId, ChatSeq), WrittenMail>) {
        let mut chat = HostChat::default();
        let mut versions = HashMap::new();
        for record in log {
            chat.tell(record);
            if let ChatEvent::Edited { message, content } = &record.event
                && let Some(mail) = chat.message(*message)
            {
                versions.insert(
                    (*message, record.seq),
                    WrittenMail::from_content(mail.from, mail.voice, content),
                );
            }
            for mail in chat.messages() {
                let (version, _) = mail.version();
                if shows(mail, Some(version)) {
                    versions.insert(
                        (mail.id, version),
                        WrittenMail::from_content(mail.from, mail.voice, &mail.content),
                    );
                }
            }
        }
        (chat, versions)
    }

    /// A writing step for each version in `versions`.
    fn steps(
        versions: &HashMap<(MessageId, ChatSeq), WrittenMail>,
    ) -> HashSet<(MessageId, Option<ChatSeq>)> {
        versions
            .keys()
            .map(|&(message, version)| (message, Some(version)))
            .collect()
    }
}
