//! The client's own copy of every host's mail log, so a client comes up
//! knowing the mail and asks a host only for what came after. Beside it,
//! what the user wrote that no host has taken ([`crate::outbox`]) and what
//! they are writing in each thread.
//!
//! Writes go to a thread of their own, batched into one transaction each:
//! a frame never waits on a commit. Everything in the log tables is a copy
//! the host still has, so a table whose shape changed is dropped and read
//! again from the host.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

use redb::{TableDefinition, TableHandle as _};
use rho_agent_types::{
    Address, ChatEvent, ChatRecord, ChatSeq, ContentPart, EndpointId, MessageId, Voice,
    content_text,
};
use rho_db::{RhoDb, Sen, SenValue};
use senax_encoder::{Decode, Encode};

use crate::ThreadId;
use crate::fold::HostChat;
use crate::outbox::{Kept, Outgoing};

/// A host in a key: its iroh identity's bytes.
type Host = [u8; 32];

/// Every record, by the host and position.
const LOG: TableDefinition<(Host, u64), Sen<ChatRecord>> = TableDefinition::new("chat7_log");
/// Where this client stands in each host's log.
const CURSOR: TableDefinition<Host, u64> = TableDefinition::new("chat7_cursor");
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
    /// A run of a host's log, and the cursor it moves to. One transaction,
    /// so the cursor never claims records that are not there.
    Records {
        host: Host,
        records: Vec<ChatRecord>,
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
/// the writing step. These are read from the existing log, not stored again.
pub struct WrittenMail {
    pub audience: MailAudience,
    pub words: String,
}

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
        let words = rho_agents_client::steps::preview(&self.words);
        if words.is_empty() {
            verb.to_owned()
        } else {
            format!("{verb}: \"{words}\"")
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
            words: content_text(content),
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
            // Older copies hold posts before each had one voice. The host
            // still has them: read the log again into new tables. Drafts and
            // unsent mail are user state and keep their existing
            // tables.
            write.delete_table("mail6_log");
            write.delete_table("mail6_cursor");
            open_or_rebuild(&mut write, LOG);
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
        Loaded {
            cursors: read
                .open_table(CURSOR)
                .iter()
                .map(|(host, cursor)| (EndpointId(host.value()), ChatSeq(cursor.value())))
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

    /// A host's whole log in order.
    pub fn read_log(&self, host: EndpointId) -> Vec<ChatRecord> {
        read_log(&self.db, host)
    }

    pub(crate) fn written_mail(
        &self,
        host: EndpointId,
        writes: &HashSet<(MessageId, ChatSeq)>,
    ) -> HashMap<(MessageId, ChatSeq), WrittenMail> {
        if writes.is_empty() {
            return HashMap::new();
        }
        self.flush();
        let log = self.db.read().open_table(LOG);
        writes
            .iter()
            .filter_map(|&(message, version)| {
                let record = |seq: ChatSeq| {
                    log.get((host.0, seq.0))
                        .map(|value| value.value().into_owned())
                };
                let ChatEvent::Posted {
                    from,
                    voice,
                    content,
                    ..
                } = record(message.0)?.event
                else {
                    return None;
                };
                let words = if version == message.0 {
                    content
                } else {
                    match record(version)?.event {
                        ChatEvent::Edited {
                            message: edited,
                            content,
                        } if edited == message => content,
                        _ => return None,
                    }
                };
                Some((
                    (message, version),
                    WrittenMail::from_content(from, voice, &words),
                ))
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

    pub fn write_records(&self, host: EndpointId, records: Vec<ChatRecord>) {
        self.send(Write::Records {
            host: host.0,
            records,
        });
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
        Write::Records { host, records } => {
            let Some(last) = records.last() else {
                return;
            };
            let through = last.seq.0;
            let mut log = transaction.open_table(LOG);
            for record in &records {
                log.insert((host, record.seq.0), SenValue::borrowed(record));
            }
            drop(log);
            let mut cursor = transaction.open_table(CURSOR);
            let held = cursor.get(host).map_or(0, |held| held.value());
            cursor.insert(host, held.max(through));
        }
        Write::Reset(host) => {
            let mut log = transaction.open_table(LOG);
            let held: Vec<u64> = log
                .range((host, 0)..=(host, u64::MAX))
                .map(|(key, _)| key.value().1)
                .collect();
            for seq in held {
                log.remove((host, seq));
            }
            drop(log);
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

/// What each write in `writes` said, and to whom: the words as `log`
/// holds them now when the write is the message's current version, else
/// as the copy recorded that version. A write the log no longer has is
/// left out.
pub fn written_mail(
    log: &HostChat,
    cache: &Cache,
    endpoint: EndpointId,
    writes: &HashSet<(MessageId, Option<ChatSeq>)>,
) -> HashMap<(MessageId, Option<ChatSeq>), WrittenMail> {
    use rho_agent_types::Revision;
    let mut result = HashMap::new();
    let mut historical = HashSet::new();
    for &(id, version) in writes {
        let Some(mail) = log.message(id) else {
            continue;
        };
        let current = match mail.revision {
            Revision::Original => version.unwrap_or(id.0) == id.0,
            Revision::Edited { seq, .. } | Revision::Recovered { seq, .. } => version == Some(seq),
            Revision::TakenBack { .. } | Revision::Deleted => false,
        };
        if current {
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

/// A host's whole log in order, from any thread.
pub(crate) fn read_log(db: &RhoDb, host: EndpointId) -> Vec<ChatRecord> {
    db.read()
        .open_table(LOG)
        .range((host.0, 0)..=(host.0, u64::MAX))
        .map(|(_, value)| value.value().into_owned())
        .collect()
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

    #[test]
    fn a_writing_step_uses_its_version_even_when_edits_share_a_clock_tick() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open_on(rho_db::client::open(dir.path()).unwrap()).unwrap();
        let id = MessageId(ChatSeq(12));
        let edit = |seq, message, words: &str| ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(31),
            event: ChatEvent::Edited {
                message,
                content: vec![ContentPart::Text { text: words.into() }],
            },
        };
        cache.write_records(
            H1,
            vec![
                record(12),
                record(13),
                edit(15, id, "first edit"),
                edit(16, id, "same clock, different words"),
                edit(17, MessageId(ChatSeq(13)), "different mail"),
            ],
        );
        let reads = HashSet::from([(id, ChatSeq(12)), (id, ChatSeq(15)), (id, ChatSeq(17))]);
        let found = cache.written_mail(H1, &reads);
        assert_eq!(found[&(id, ChatSeq(12))].words, "m12");
        assert_eq!(found[&(id, ChatSeq(15))].words, "first edit");
        assert!(!found.contains_key(&(id, ChatSeq(17))));
        assert!(cache.written_mail(H2, &reads).is_empty());
    }

    #[test]
    fn refreshing_the_copy_leaves_unsent_mail_and_drafts_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let outgoing = Outgoing {
            at: UnixMs(3),
            parent: Some(MessageId(ChatSeq(2))),
            failed_start: None,
            settles: None,
            content: vec![ContentPart::Text {
                text: "unsent".into(),
            }],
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
                write
                    .open_table(TableDefinition::<(Host, u64), Sen<ChatRecord>>::new(
                        "mail6_log",
                    ))
                    .insert((H1.0, 2), SenValue::borrowed(&record(2)));
                write
                    .open_table(TableDefinition::<Host, u64>::new("mail6_cursor"))
                    .insert(H1.0, 2);
                write
                    .open_table(OUTBOX)
                    .insert((H1.0, 17), SenValue::borrowed(&outgoing));
                write
                    .open_table(DRAFTS)
                    .insert((H2.0, 8), "keep this draft");
                write.commit();
            });
        let cache = Cache::open_on(db).unwrap();
        let loaded = cache.load();
        assert!(loaded.cursors.is_empty(), "the host log must replay");
        assert!(cache.read_log(H1).is_empty());
        assert_eq!(loaded.outbox, [(H1, 17, outgoing)]);
        assert_eq!(
            loaded.drafts,
            [(H2, Some(MessageId(ChatSeq(8))), "keep this draft".into())]
        );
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

    /// The log, cursor, outbox and drafts come back as written; a reset
    /// drops one host's log and cursor and leaves the other's.
    #[test]
    fn the_copy_reads_back_what_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let cache = Cache::open_on(db.clone()).unwrap();
        cache.write_records(H1, vec![record(1), record(2)]);
        cache.write_records(H2, vec![record(1)]);
        cache.write_records(H1, vec![record(3)]);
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
        assert_eq!(
            cache
                .read_log(H1)
                .iter()
                .map(|record| record.seq.0)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );

        cache.reset(H1);
        cache.flush();
        assert!(cache.read_log(H1).is_empty());
        assert_eq!(cache.load().cursors, [(H2, ChatSeq(1))]);
        assert_eq!(cache.read_log(H2).len(), 1);
        drop(cache);
        // Opened again on the same file: the tables are the same shape, so
        // nothing is dropped.
        let cache = Cache::open_on(db).unwrap();
        assert_eq!(cache.read_log(H2).len(), 1);
    }
}
