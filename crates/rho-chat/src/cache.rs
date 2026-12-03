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

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::mpsc;

use redb::{TableDefinition, TableHandle as _};
use rho_agent_types::{
    Address, AgentId, ChatEvent, ChatRecord, ChatSeq, ContentPart, EndpointId, LabelBinding,
    LabelName, Message, MessageId, Revision, RuntimeCatalogue, UnixMs, Voice, content_text,
};
use rho_db::{RhoDb, Sen, SenValue};
use rho_dealer::Addressed as _;
use senax_encoder::{Decode, Encode};

use crate::draft::{Draft, DraftImage, ImageKey, Unsent, UnsentState};
use crate::fold::{Facts, HostChat, Joins};
use crate::outbox::{Kept, Outgoing};
use crate::{LocalThreadId, ThreadId, UnsentId};

/// A host in a key: its iroh identity's bytes.
type Host = [u8; 32];

/// Every message of each host's log as it stands, deleted ones as their
/// mark, by the host and the message's id.
const MAIL: TableDefinition<(Host, u64), Sen<Message>> = TableDefinition::new("chat9_mail");
/// What the log says of a message beyond its words ([`Facts`]), for each
/// that has any.
const FACTS: TableDefinition<(Host, u64), Sen<Facts>> = TableDefinition::new("chat9_facts");
/// The threads each agent joined.
const JOINS: TableDefinition<(Host, AgentId), Sen<Joins>> = TableDefinition::new("chat9_joins");
/// What each of a host's labels binds, by the host and the label's name.
const LABELS: TableDefinition<(Host, &str), Sen<LabelBinding>> =
    TableDefinition::new("chat9_labels");
/// What a version of a message said once it is not the one the message
/// shows, for a transcript's writing step that names it: by the host, the
/// message and the version.
const WRITTEN: TableDefinition<(Host, u64, u64), Sen<WrittenMail>> =
    TableDefinition::new("chat9_written");
/// How far this client read each host's log: what the mail tables hold.
const CURSOR: TableDefinition<Host, u64> = TableDefinition::new("chat9_cursor");
/// What the user wrote that no host has taken yet, by host and client id.
const OUTBOX: TableDefinition<(Host, u64), Sen<Outgoing>> = TableDefinition::new("chat4_outbox");
/// What the user is writing in each thread and has not sent, by the
/// thread's address: a host's `thread:` or a local thread's `note:`.
/// Sending moves it to the outbox.
const DRAFTS: TableDefinition<&str, Sen<DraftRow>> = TableDefinition::new("chat4_draft");
/// The bytes of the images pasted into drafts, by their hash, which a
/// draft in [`DRAFTS`] or [`UNSENT`] names them by: the words are written
/// on every letter, an image once. Those no draft names any longer go as
/// the copy opens.
const DRAFT_IMAGES: TableDefinition<ImageKey, &[u8]> = TableDefinition::new("chat4_draft_images");
/// The threads this device is writing that no host has yet, by their id.
const UNSENT: TableDefinition<u64, Sen<UnsentRow>> = TableDefinition::new("chat4_unsent");
/// The runtimes each host said it offers in its last hello, so `:model`
/// knows them while the host is away.
const RUNTIMES: TableDefinition<Host, Sen<RuntimeCatalogue>> =
    TableDefinition::new("chat4_runtimes");
/// Temporary client-side map from pre-PQ Ed25519 host endpoints to their
/// post-quantum ML-DSA-65 endpoints, discovered by matching the host's first
/// logged message.
const LEGACY_HOSTS: TableDefinition<Host, Host> =
    TableDefinition::new("rho_legacy_host_endpoints_v1");

/// A [`Draft`] on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
struct DraftRow {
    text: String,
    pasted: Vec<(usize, usize)>,
    /// The images pasted into it, their bytes kept in [`DRAFT_IMAGES`].
    #[senax(default)]
    images: Vec<ImageRef>,
    /// When its words last changed ([`Draft::changed`]). None on a row an
    /// older build wrote, which reads as changed when the copy opens.
    #[senax(default)]
    changed: Option<UnixMs>,
}

impl DraftRow {
    fn of(draft: &Draft) -> Self {
        Self {
            text: draft.text.clone(),
            pasted: draft
                .pasted
                .iter()
                .map(|range| (range.start, range.end))
                .collect(),
            changed: Some(draft.changed),
            images: draft
                .images
                .iter()
                .map(|image| ImageRef {
                    media_type: image.media_type().to_owned(),
                    key: image.key(),
                })
                .collect(),
        }
    }

    /// The draft, its images' bytes found in `bytes`.
    fn draft(self, bytes: &ImageBytes) -> Draft {
        Draft {
            text: self.text,
            pasted: self
                .pasted
                .into_iter()
                .map(|(start, end)| start..end)
                .collect(),
            images: self
                .images
                .into_iter()
                .filter_map(|image| {
                    let data = bytes.get(&image.key)?.clone();
                    Some(DraftImage::new(image.media_type, data))
                })
                .collect(),
            changed: self.changed.unwrap_or_else(UnixMs::now),
        }
    }
}

/// A [`DraftImage`] as a draft on disk names it.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
struct ImageRef {
    media_type: String,
    key: ImageKey,
}

/// What [`DRAFT_IMAGES`] holds, read whole as the copy loads.
type ImageBytes = HashMap<ImageKey, std::sync::Arc<[u8]>>;

/// An [`Unsent`] thread on disk.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
struct UnsentRow {
    at: UnixMs,
    draft: DraftRow,
    origin: Option<(EndpointId, MessageId)>,
    under: Option<(EndpointId, MessageId)>,
    /// The host it was sent to, while it waits for a thread.
    sending: Option<EndpointId>,
    /// What is written after it was sent.
    #[senax(default)]
    reply: DraftRow,
    /// Why its host refused it when it was last sent.
    #[senax(default)]
    refused: Option<String>,
}

impl UnsentRow {
    fn of(unsent: &Unsent) -> Self {
        let thread = |thread: ThreadId| (thread.host, thread.message);
        Self {
            at: unsent.at,
            draft: DraftRow::of(&unsent.draft),
            origin: unsent.origin.map(thread),
            under: unsent.under.map(thread),
            sending: match unsent.state {
                UnsentState::Sending(host) => Some(host),
                UnsentState::Writing | UnsentState::Refused(_) => None,
            },
            reply: DraftRow::of(&unsent.reply),
            refused: match &unsent.state {
                UnsentState::Refused(reason) => Some(reason.clone()),
                UnsentState::Writing | UnsentState::Sending(_) => None,
            },
        }
    }

    fn unsent(self, bytes: &ImageBytes) -> Unsent {
        let thread = |(host, message)| ThreadId { host, message };
        Unsent {
            at: self.at,
            draft: self.draft.draft(bytes),
            origin: self.origin.map(thread),
            under: self.under.map(thread),
            // A start refused before its words stayed its opening was
            // given them back in its draft, with what followed them: they
            // read as its opening now, which the user writes again in
            // place.
            state: match (self.sending, self.refused) {
                (Some(host), _) => UnsentState::Sending(host),
                (None, Some(reason)) => UnsentState::Refused(reason),
                (None, None) => UnsentState::Writing,
            },
            reply: self.reply.draft(bytes),
        }
    }
}

/// What older builds kept of the user's words, converted once when the
/// copy opens into the tables above, in the same transaction that drops
/// the old ones. Temporary (`temp-migration`): until every device has run
/// this build. The older mail copies (`chat7_*`, `chat8_*`) are dropped
/// with them and read again from the hosts: they held projects, which
/// each host has since made labels, tags and moves in its own log.
///
/// What converts: each queued reply and retry, as it was; each idea the
/// outbox held, queued or refused, and the idea being written, as an
/// unsent thread of its words, a queued idea still queued as a start to
/// its host. An idea names its project's label in front of its words, as
/// `:tide`, only when the project's name is one the host's migration
/// keeps as it is: already a label, and no other project on the host
/// reads the same once its punctuation and case are gone, so none took
/// the name first. A queued idea whose label cannot be named so waits as
/// an unsent thread for the user to send, rather than start somewhere its
/// words did not ask for. Its `on:` line comes along as `:model`.
mod legacy {
    use rho_agent_types::{
        Directives, MessageVersion, ProjectConfig, ProjectMode, RuntimeLabel, UnixMs,
    };

    use super::*;
    use crate::outbox::{Delivery, OutgoingState};

    pub(super) const OUTBOX: TableDefinition<(Host, u64), Sen<Outgoing>> =
        TableDefinition::new("chat3_outbox");
    pub(super) const DRAFTS: TableDefinition<(Host, u64), &str> =
        TableDefinition::new("chat3_draft");
    pub(super) const IDEA: TableDefinition<(), Sen<IdeaDraft>> =
        TableDefinition::new("chat_idea_draft_v1");
    pub(super) const FRAME_IDEA_V1: TableDefinition<(), (&str, &str)> =
        TableDefinition::new("gui_frame_idea_draft_v1");
    pub(super) const FRAME_IDEA_V2: TableDefinition<(), Sen<Option<IdeaDraft>>> =
        TableDefinition::new("gui_frame_idea_draft_v2");
    pub(super) const MAIL: TableDefinition<(Host, u64), Sen<Message>> =
        TableDefinition::new("chat8_mail");
    pub(super) const FACTS: TableDefinition<(Host, u64), Sen<Facts>> =
        TableDefinition::new("chat8_facts");
    /// Every table an older build kept that this one drops.
    const GONE: [&str; 13] = [
        "chat3_outbox",
        "chat3_draft",
        "chat_idea_draft_v1",
        "chat_last_project_v1",
        "gui_frame_idea_draft_v1",
        "gui_frame_idea_draft_v2",
        "chat7_log",
        "chat7_cursor",
        "chat8_mail",
        "chat8_facts",
        "chat8_joins",
        "chat8_written",
        "chat8_cursor",
    ];

    /// A message in the old outbox.
    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    pub(super) struct Outgoing {
        pub at: UnixMs,
        pub parent: Option<MessageId>,
        #[senax(rename = "reply_to")]
        pub failed_start: Option<MessageId>,
        pub settles: Option<MessageVersion>,
        pub content: Vec<ContentPart>,
        #[senax(default)]
        pub delivery: OldDelivery,
        pub runtime: Option<RuntimeLabel>,
        #[senax(default)]
        pub mode: Option<ProjectMode>,
        #[senax(default)]
        pub state: OutgoingState,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
    pub(super) enum OldDelivery {
        #[default]
        Mail,
        Idea,
        Retry,
    }

    /// The idea being written, with its `to:`, `on:` and `in:` lines.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
    pub(super) struct IdeaDraft {
        /// The project's `thread:` address the `to:` line chose.
        pub address: Option<String>,
        pub recipient: String,
        pub runtime: Option<String>,
        #[senax(default)]
        pub mode: Option<String>,
        pub text: String,
    }

    /// What the old copy said of a message, of which only a project's
    /// name is read.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
    pub(super) struct Facts {
        pub name: Option<String>,
        pub project: Option<ProjectConfig>,
    }

    /// What converts, to be written in the new tables.
    #[derive(Default)]
    pub(super) struct Converted {
        outbox: Vec<(Host, u64, super::Outgoing)>,
        drafts: Vec<(String, Draft)>,
        unsent: Vec<(u64, Unsent)>,
        /// Whether any old table is there to drop.
        old: bool,
    }

    impl Converted {
        pub(super) fn write(self, write: &mut rho_db::WriteTxn) {
            if !self.old {
                return;
            }
            let mut outbox = write.open_table(super::OUTBOX);
            for (host, id, outgoing) in &self.outbox {
                outbox.insert((*host, *id), SenValue::borrowed(outgoing));
            }
            drop(outbox);
            let mut drafts = write.open_table(super::DRAFTS);
            for (thread, draft) in &self.drafts {
                drafts.insert(thread.as_str(), SenValue::Owned(DraftRow::of(draft)));
            }
            drop(drafts);
            let mut unsent = write.open_table(super::UNSENT);
            for (id, thread) in &self.unsent {
                unsent.insert(*id, SenValue::Owned(UnsentRow::of(thread)));
            }
            drop(unsent);
            for table in GONE {
                write.delete_table(table);
            }
        }
    }

    /// The project names an old copy of a host's mail holds, by anchor.
    struct Projects<'a> {
        read: &'a rho_db::ReadTxn,
        hosts: HashMap<Host, Vec<(MessageId, String)>>,
    }

    impl Projects<'_> {
        fn on(&mut self, host: Host) -> &[(MessageId, String)] {
            let read = self.read;
            self.hosts.entry(host).or_insert_with(|| {
                if !read.has_table(FACTS.name()) || !read.has_table(MAIL.name()) {
                    return Vec::new();
                }
                let mail = read.open_table(MAIL);
                read.open_table(FACTS)
                    .range((host, 0)..=(host, u64::MAX))
                    .filter_map(|(key, facts)| {
                        let facts = facts.value().into_owned();
                        facts.project?;
                        let anchor = MessageId(ChatSeq(key.value().1));
                        let name = facts.name.or_else(|| {
                            Some(
                                mail.get((host, anchor.0.0))?
                                    .value()
                                    .into_owned()
                                    .headline(),
                            )
                        })?;
                        Some((anchor, name))
                    })
                    .collect()
            })
        }

        /// The label the host's migration made of the project at
        /// `anchor`, when it can be named with no doubt.
        fn label(&mut self, host: Host, anchor: MessageId) -> Option<LabelName> {
            let projects = self.on(host);
            let (_, name) = projects.iter().find(|(id, _)| *id == anchor)?;
            let label = LabelName::parse(name).ok()?;
            let bare = |name: &str| -> String {
                name.chars()
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect()
            };
            let alike = projects
                .iter()
                .filter(|(_, other)| bare(other) == bare(name))
                .count();
            (alike == 1).then_some(label)
        }

        /// The version of `message` the old copy shows, for a reply that
        /// named it before replies said what they saw.
        fn version(&self, host: Host, message: MessageId) -> ChatSeq {
            if !self.read.has_table(MAIL.name()) {
                return message.0;
            }
            self.read
                .open_table(MAIL)
                .get((host, message.0.0))
                .map_or(message.0, |mail| mail.value().into_owned().version().0)
        }
    }

    /// An unsent thread's words: the label and model an idea named on its
    /// lines, as tokens, then what it said.
    fn words(label: Option<&LabelName>, model: Option<&str>, text: &str) -> String {
        let mut words = String::new();
        if let Some(label) = label {
            words.push(':');
            words.push_str(label.as_str());
            words.push(' ');
        }
        if let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) {
            words.push_str(":model ");
            words.push_str(model);
            words.push(' ');
        }
        words.push_str(text);
        words
    }

    fn unsent(at: UnixMs, text: String, origin: Option<ThreadId>, state: UnsentState) -> Unsent {
        Unsent {
            at,
            draft: Draft {
                text,
                ..Draft::default()
            },
            origin,
            under: None,
            state,
            reply: Draft::default(),
        }
    }

    pub(super) fn read(db: &RhoDb) -> Converted {
        let read = db.read();
        let mut converted = Converted {
            old: GONE.iter().any(|table| read.has_table(table)),
            ..Converted::default()
        };
        if !converted.old {
            return converted;
        }
        let mut projects = Projects {
            read: &read,
            hosts: HashMap::new(),
        };
        if read.has_table(OUTBOX.name()) {
            for (key, row) in read.open_table(OUTBOX).iter() {
                let (host, id) = key.value();
                let old = row.value().into_owned();
                let text = content_text(&old.content);
                let model = old.runtime.as_ref().map(ToString::to_string);
                let delivery = match (old.delivery, old.parent, old.failed_start) {
                    (OldDelivery::Retry, Some(thread), Some(failed_start)) => Delivery::Retry {
                        thread,
                        failed_start,
                        directives: Directives::default(),
                    },
                    (OldDelivery::Mail | OldDelivery::Retry, Some(parent), named) => {
                        Delivery::Mail {
                            parent,
                            settles: old.settles.or_else(|| {
                                let message = named?;
                                Some(MessageVersion {
                                    message,
                                    version: projects.version(host, message),
                                })
                            }),
                        }
                    }
                    (OldDelivery::Idea, Some(anchor), _) => {
                        let label = projects.label(host, anchor);
                        let origin = Some(ThreadId {
                            host: EndpointId(host),
                            message: anchor,
                        });
                        let words = words(label.as_ref(), model.as_deref(), &text);
                        match (label, &old.state) {
                            (Some(label), OutgoingState::Queued) => {
                                converted.outbox.push((
                                    host,
                                    id,
                                    super::Outgoing {
                                        at: old.at,
                                        labels: vec![label],
                                        content: old.content.clone(),
                                        delivery: Delivery::Start {
                                            directives: Directives {
                                                model: old.runtime.clone(),
                                                ..Directives::default()
                                            },
                                        },
                                        state: OutgoingState::Queued,
                                    },
                                ));
                                let sending = UnsentState::Sending(EndpointId(host));
                                converted
                                    .unsent
                                    .push((id, unsent(old.at, words, origin, sending)));
                            }
                            _ => converted
                                .unsent
                                .push((id, unsent(old.at, words, origin, UnsentState::Writing))),
                        }
                        continue;
                    }
                    // Words for no thread: the user's still, to send again.
                    _ => {
                        let words = words(None, model.as_deref(), &text);
                        converted
                            .unsent
                            .push((id, unsent(old.at, words, None, UnsentState::Writing)));
                        continue;
                    }
                };
                converted.outbox.push((
                    host,
                    id,
                    super::Outgoing {
                        at: old.at,
                        labels: Vec::new(),
                        content: old.content,
                        delivery,
                        state: old.state,
                    },
                ));
            }
        }
        if read.has_table(DRAFTS.name()) {
            for (key, text) in read.open_table(DRAFTS).iter() {
                let ((host, parent), text) = (key.value(), text.value().to_owned());
                if text.trim().is_empty() {
                    continue;
                }
                if parent == 0 {
                    let id = rand::random();
                    let thread = unsent(UnixMs::now(), text, None, UnsentState::Writing);
                    converted.unsent.push((id, thread));
                    continue;
                }
                let thread = ThreadId {
                    host: EndpointId(host),
                    message: MessageId(ChatSeq(parent)),
                };
                converted.drafts.push((
                    thread.address().to_string(),
                    Draft {
                        text,
                        ..Draft::default()
                    },
                ));
            }
        }
        if let Some(idea) = idea_draft(&read) {
            let project = idea
                .address
                .as_deref()
                .and_then(rho_dealer::Address::parse)
                .and_then(|address| ThreadId::from_address(&address));
            let label = project.and_then(|project| projects.label(project.host.0, project.message));
            let words = words(label.as_ref(), idea.runtime.as_deref(), &idea.text);
            if !words.trim().is_empty() {
                let thread = unsent(UnixMs::now(), words, project, UnsentState::Writing);
                converted.unsent.push((rand::random(), thread));
            }
        }
        converted
    }

    /// The idea being written: chat's, or, on a device that never moved
    /// it, the frame's. A written `gui_frame_idea_draft_v2`, even an empty
    /// one, replaced v1.
    fn idea_draft(read: &rho_db::ReadTxn) -> Option<IdeaDraft> {
        if read.has_table(IDEA.name()) {
            return Some(read.open_table(IDEA).get(())?.value().into_owned());
        }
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
}

/// What the copy holds when a client starts.
#[derive(Debug, Default, PartialEq)]
pub struct Loaded {
    /// Each host's cursor.
    pub cursors: Vec<(EndpointId, ChatSeq)>,
    pub outbox: Vec<(EndpointId, u64, Outgoing)>,
    pub drafts: Vec<(ThreadId, Draft)>,
    pub local_drafts: Vec<(LocalThreadId, Draft)>,
    pub unsent: Vec<(UnsentId, Unsent)>,
    /// What each host offered in its last hello.
    pub runtimes: Vec<(EndpointId, RuntimeCatalogue)>,
}

enum Write {
    /// What a run of a host's log changed, and the cursor it moves to. One
    /// transaction, so the cursor never claims records that are not in.
    Folded {
        host: Host,
        through: ChatSeq,
        mail: Vec<Message>,
        /// What the fold let go ([`HostChat::tell`]), which the copy drops.
        gone: Vec<MessageId>,
        facts: Vec<(MessageId, Facts)>,
        joins: Vec<(AgentId, Joins)>,
        /// Each label a record named, with what it binds after the run.
        labels: Vec<(LabelName, Option<LabelBinding>)>,
        written: Vec<((MessageId, ChatSeq), WrittenMail)>,
    },
    /// A host's log is not the one the copy holds: the copy starts over.
    Reset(Host),
    /// Temporary pre-PQ -> ML-DSA-65 host migration: persist alias, move
    /// outbox/drafts/unsent from `old` to `new`, and drop stale `old` mail.
    MigrateHost(Host, Host),
    Outbox(Host, Kept),
    /// A thread's draft, by its address, as it stands; an empty one goes.
    /// A thread's draft by its address; none once it is empty.
    /// Its images go with it, their bytes kept once.
    Draft(String, Option<DraftRow>, Vec<DraftImage>),
    /// An unsent thread as it stands; `None` once it is gone.
    Unsent(UnsentId, Option<Unsent>),
    /// The runtimes a host said it offers.
    Runtimes(Host, RuntimeCatalogue),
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
            words: preview(&content_text(content)),
        }
    }
}

/// The first line of `text`, cut to a hundred characters, with `…` when
/// anything was left out: what a card says of a message.
fn preview(text: &str) -> String {
    let mut lines = text.trim().lines();
    let line = lines.next().unwrap_or_default();
    let mut result = line.chars().take(100).collect::<String>();
    if result.len() < line.len() || lines.next().is_some() {
        result.truncate(result.trim_end().len());
        result.push('…');
    }
    result
}

/// Matches two host logs by their earliest message `(id, at, from)` so a
/// client can recognize a host whose `EndpointId` changed (pre-PQ Ed25519 ->
/// ML-DSA-65) without touching the host protocol.
pub(crate) fn same_first_message(a: &Message, b: &Message) -> bool {
    a.id == b.id && a.at == b.at && a.from == b.from
}

/// Temporary client-side startup migration from pre-PQ Ed25519 host
/// `EndpointId`s to post-quantum ML-DSA-65 `EndpointId`s.
///
/// 1. Loads any already-discovered `old -> new` mappings from
///    `rho_legacy_host_endpoints_v1` and registers them with
///    [`rho_dealer::address::register_host_alias`] so ledger marks, recent
///    places, and focus entries resolve to the new host id.
/// 2. Compares each attached host's earliest cached message in `chat9_mail`
///    against unattached hosts in `chat9_cursor`; when they match, persists the
///    mapping, migrates `outbox` / `draft` / `unsent` rows onto the new host
///    id, and clears stale `old` mail cache tables.
pub fn migrate_legacy_hosts(
    db: &RhoDb,
    attached: &[EndpointId],
) -> Vec<(EndpointId, EndpointId)> {
    let read = db.read();
    let mut persisted: Vec<(EndpointId, EndpointId)> = Vec::new();
    if read.has_table(LEGACY_HOSTS.name()) {
        for (old, new) in read.open_table(LEGACY_HOSTS).iter() {
            let old = EndpointId(old.value());
            let new = EndpointId(new.value());
            rho_dealer::address::register_host_alias(&old.to_string(), &new.to_string());
            persisted.push((old, new));
        }
    }

    let mut to_migrate: Vec<(EndpointId, EndpointId)> = Vec::new();
    if read.has_table(MAIL.name()) && read.has_table(CURSOR.name()) {
        let mail = read.open_table(MAIL);
        let cursor = read.open_table(CURSOR);
        let first_message = |host: EndpointId| -> Option<Message> {
            mail.range((host.0, 0)..=(host.0, u64::MAX))
                .next()
                .map(|(_, msg)| msg.value().into_owned())
        };
        let attached_first: Vec<(EndpointId, Message)> = attached
            .iter()
            .copied()
            .filter_map(|id| Some((id, first_message(id)?)))
            .collect();
        let unattached: Vec<EndpointId> = cursor
            .iter()
            .map(|(host, _)| EndpointId(host.value()))
            .filter(|id| !attached.contains(id))
            .collect();
        for old_id in unattached {
            let Some(old_msg) = first_message(old_id) else {
                continue;
            };
            if let Some((new_id, _)) = attached_first
                .iter()
                .find(|(new_id, new_msg)| *new_id != old_id && same_first_message(&old_msg, new_msg))
            {
                to_migrate.push((old_id, *new_id));
            }
        }
        // If an earlier run persisted the alias before finishing table cleanup,
        // finish migrating any leftover rows for `old_id`.
        let outbox = read.has_table(OUTBOX.name()).then(|| read.open_table(OUTBOX));
        for &(old_id, new_id) in &persisted {
            if to_migrate.iter().any(|(o, _)| *o == old_id) {
                continue;
            }
            let has_cursor = cursor.get(old_id.0).is_some();
            let has_outbox = outbox.as_ref().is_some_and(|table| {
                table
                    .range((old_id.0, 0)..=(old_id.0, u64::MAX))
                    .next()
                    .is_some()
            });
            if has_cursor || has_outbox {
                to_migrate.push((old_id, new_id));
            }
        }
    }
    drop(read);

    if !to_migrate.is_empty()
        && let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build()
    {
        runtime.block_on(async {
            let mut write = db.write().await;
            open_or_rebuild(&mut write, MAIL);
            open_or_rebuild(&mut write, FACTS);
            open_or_rebuild(&mut write, JOINS);
            open_or_rebuild(&mut write, LABELS);
            open_or_rebuild(&mut write, WRITTEN);
            open_or_rebuild(&mut write, CURSOR);
            write.open_table(OUTBOX);
            write.open_table(DRAFTS);
            write.open_table(UNSENT);
            open_or_rebuild(&mut write, RUNTIMES);
            write.open_table(LEGACY_HOSTS);
            for &(old_id, new_id) in &to_migrate {
                apply_migrate_host(&mut write, old_id.0, new_id.0);
                rho_dealer::address::register_host_alias(&old_id.to_string(), &new_id.to_string());
            }
            write.commit();
        });
    }
    to_migrate
}

fn clear_host_tables(transaction: &mut rho_db::WriteTxn, host: Host) {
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
    let mut table = transaction.open_table(LABELS);
    let held: Vec<String> = table
        .range((host, "")..)
        .take_while(|(key, _)| key.value().0 == host)
        .map(|(key, _)| key.value().1.to_owned())
        .collect();
    for name in held {
        table.remove((host, name.as_str()));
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
    transaction.open_table(RUNTIMES).remove(host);
}

fn apply_migrate_host(transaction: &mut rho_db::WriteTxn, old: Host, new: Host) {
    if old == new {
        return;
    }
    transaction.open_table(LEGACY_HOSTS).insert(old, new);
    {
        let mut outbox = transaction.open_table(OUTBOX);
        let moved: Vec<(u64, Outgoing)> = outbox
            .range((old, 0)..=(old, u64::MAX))
            .map(|(key, value)| (key.value().1, value.value().into_owned()))
            .collect();
        for (id, outgoing) in moved {
            outbox.remove((old, id));
            if outbox.get((new, id)).is_none() {
                outbox.insert((new, id), SenValue::borrowed(&outgoing));
            }
        }
    }
    {
        let old_prefix = format!("{}:{}/", ThreadId::KIND, EndpointId(old));
        let new_prefix = format!("{}:{}/", ThreadId::KIND, EndpointId(new));
        let mut drafts = transaction.open_table(DRAFTS);
        let moved: Vec<(String, String, DraftRow)> = drafts
            .iter()
            .filter_map(|(key, value)| {
                let old_key = key.value();
                let suffix = old_key.strip_prefix(&old_prefix)?;
                Some((
                    old_key.to_owned(),
                    format!("{new_prefix}{suffix}"),
                    value.value().into_owned(),
                ))
            })
            .collect();
        for (old_key, new_key, row) in moved {
            drafts.remove(old_key.as_str());
            if drafts.get(new_key.as_str()).is_none() {
                drafts.insert(new_key.as_str(), SenValue::Owned(row));
            }
        }
    }
    {
        let old_ep = EndpointId(old);
        let new_ep = EndpointId(new);
        let mut unsent = transaction.open_table(UNSENT);
        let moved: Vec<(u64, UnsentRow)> = unsent
            .iter()
            .filter_map(|(key, value)| {
                let mut row = value.value().into_owned();
                let mut changed = false;
                if let Some((host, _)) = &mut row.origin
                    && *host == old_ep
                {
                    *host = new_ep;
                    changed = true;
                }
                if let Some((host, _)) = &mut row.under
                    && *host == old_ep
                {
                    *host = new_ep;
                    changed = true;
                }
                if row.sending == Some(old_ep) {
                    row.sending = Some(new_ep);
                    changed = true;
                }
                changed.then_some((key.value(), row))
            })
            .collect();
        for (id, row) in moved {
            unsent.insert(id, SenValue::Owned(row));
        }
    }
    clear_host_tables(transaction, old);
}

impl Cache {
    /// The copy's tables in a database somebody else opened. Every other
    /// kind of client state is in there too, under its own names; this
    /// touches the copy's and nothing else.
    pub fn open_on(db: RhoDb) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let converted = legacy::read(&db);
        runtime.block_on(async {
            let mut write = db.write().await;
            open_or_rebuild(&mut write, MAIL);
            open_or_rebuild(&mut write, FACTS);
            open_or_rebuild(&mut write, JOINS);
            open_or_rebuild(&mut write, LABELS);
            open_or_rebuild(&mut write, WRITTEN);
            open_or_rebuild(&mut write, CURSOR);
            write.open_table(OUTBOX);
            write.open_table(DRAFTS);
            write.open_table(DRAFT_IMAGES);
            write.open_table(UNSENT);
            open_or_rebuild(&mut write, RUNTIMES);
            converted.write(&mut write);
            drop_unnamed_images(&mut write);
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
        let bytes: ImageBytes = read
            .open_table(DRAFT_IMAGES)
            .iter()
            .map(|(key, data)| (key.value(), data.value().into()))
            .collect();
        let mut drafts = Vec::new();
        let mut local_drafts = Vec::new();
        for (key, row) in read.open_table(DRAFTS).iter() {
            let row = row.value().into_owned();
            let Some(address) = rho_dealer::Address::parse(key.value()) else {
                continue;
            };
            if let Some(thread) = ThreadId::from_address(&address) {
                drafts.push((thread, row.draft(&bytes)));
            } else if let Some(local) = LocalThreadId::from_address(&address) {
                local_drafts.push((local, row.draft(&bytes)));
            }
        }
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
            drafts,
            local_drafts,
            unsent: read
                .open_table(UNSENT)
                .iter()
                .map(|(id, row)| {
                    let unsent = row.value().into_owned().unsent(&bytes);
                    (UnsentId(id.value()), unsent)
                })
                .collect(),
            runtimes: read
                .open_table(RUNTIMES)
                .iter()
                .map(|(host, runtimes)| (EndpointId(host.value()), runtimes.value().into_owned()))
                .collect(),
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

    /// Tells `chat`, `host`'s mail as this client holds it, each of
    /// `records`, and writes what they changed: each message, fact, join
    /// and label a record names, as `chat` holds it after the run, and the
    /// words of each version a record put out of sight.
    pub fn fold(&self, host: EndpointId, chat: &mut HostChat, records: &[ChatRecord]) {
        if let Some(folded) = folded(host.0, chat, records) {
            self.send(folded);
        }
    }

    pub fn reset(&self, host: EndpointId) {
        self.send(Write::Reset(host.0));
    }

    pub fn migrate_host(&self, old: EndpointId, new: EndpointId) {
        self.send(Write::MigrateHost(old.0, new.0));
    }

    /// Writes what was folded away from the cache, in order.
    pub(crate) fn write(&self, Writes(writes): Writes) {
        for write in writes {
            self.send(write);
        }
    }

    pub fn write_outbox(&self, host: EndpointId, kept: Kept) {
        self.send(Write::Outbox(host.0, kept));
    }

    /// A thread's draft as it stands, by the thread's address; empty drops
    /// it.
    pub fn write_draft(&self, thread: &rho_dealer::Address, draft: Draft) {
        let row = (!draft.is_empty()).then(|| DraftRow::of(&draft));
        self.send(Write::Draft(thread.to_string(), row, draft.images));
    }

    /// A `🔒` local thread's draft as it stands; empty drops it.
    pub fn write_local_draft(&self, thread: LocalThreadId, draft: Draft) {
        self.write_draft(&thread.address(), draft);
    }

    /// An unsent thread as it stands; `None` once it is sent or gone.
    pub fn write_unsent(&self, id: UnsentId, unsent: Option<Unsent>) {
        self.send(Write::Unsent(id, unsent));
    }

    /// The runtimes `host` said it offers.
    pub fn write_runtimes(&self, host: EndpointId, runtimes: RuntimeCatalogue) {
        self.send(Write::Runtimes(host.0, runtimes));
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

/// Writes made away from the cache, for [`Cache::write`]: the reader of
/// the logs folds what the sessions sent while it read, off the window.
#[derive(Default)]
pub(crate) struct Writes(Vec<Write>);

impl Writes {
    /// [`Cache::fold`], kept for later.
    pub(crate) fn fold(&mut self, host: EndpointId, chat: &mut HostChat, records: &[ChatRecord]) {
        self.0.extend(folded(host.0, chat, records));
    }

    /// [`Cache::reset`], kept for later.
    pub(crate) fn reset(&mut self, host: EndpointId) {
        self.0.push(Write::Reset(host.0));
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
            gone,
            facts,
            joins,
            labels,
            written,
        } => {
            let mut table = transaction.open_table(MAIL);
            for mail in &mail {
                table.insert((host, mail.id.0.0), SenValue::borrowed(mail));
            }
            for id in gone {
                table.remove((host, id.0.0));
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
            let mut table = transaction.open_table(LABELS);
            for (name, binding) in &labels {
                match binding {
                    Some(binding) => {
                        table.insert((host, name.as_str()), SenValue::borrowed(binding))
                    }
                    None => table.remove((host, name.as_str())),
                };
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
            clear_host_tables(transaction, host);
        }
        Write::MigrateHost(old, new) => {
            apply_migrate_host(transaction, old, new);
        }
        Write::Outbox(host, Kept::Put(id, outgoing)) => {
            transaction
                .open_table(OUTBOX)
                .insert((host, id), SenValue::borrowed(&outgoing));
        }
        Write::Outbox(host, Kept::Gone(id)) => {
            transaction.open_table(OUTBOX).remove((host, id));
        }
        Write::Draft(thread, row, images) => {
            keep_images(transaction, &images);
            let mut drafts = transaction.open_table(DRAFTS);
            match row {
                None => drafts.remove(thread.as_str()),
                Some(row) => drafts.insert(thread.as_str(), SenValue::Owned(row)),
            };
        }
        Write::Unsent(id, Some(unsent)) => {
            keep_images(transaction, &unsent.draft.images);
            keep_images(transaction, &unsent.reply.images);
            transaction
                .open_table(UNSENT)
                .insert(id.0, SenValue::Owned(UnsentRow::of(&unsent)));
        }
        Write::Unsent(id, None) => {
            transaction.open_table(UNSENT).remove(id.0);
        }
        Write::Runtimes(host, runtimes) => {
            transaction
                .open_table(RUNTIMES)
                .insert(host, SenValue::Owned(runtimes));
        }
        Write::Flush(done) => flushed.push(done),
    }
}

/// Writes the bytes of each of `images` [`DRAFT_IMAGES`] does not hold
/// yet: the same image is written once, however often its draft is.
fn keep_images(transaction: &mut rho_db::WriteTxn, images: &[DraftImage]) {
    let mut table = transaction.open_table(DRAFT_IMAGES);
    for image in images {
        if table.get(image.key()).is_none() {
            table.insert(image.key(), &**image.data());
        }
    }
}

/// Lets go of the images in [`DRAFT_IMAGES`] that no draft names any
/// longer, sent or let go: a draft's words are written on every letter,
/// so its images are not taken out with each write but here, as the copy
/// opens.
fn drop_unnamed_images(write: &mut rho_db::WriteTxn) {
    let mut named = HashSet::new();
    for (_, row) in write.open_table(DRAFTS).iter() {
        let row = row.value().into_owned();
        named.extend(row.images.iter().map(|image| image.key));
    }
    for (_, row) in write.open_table(UNSENT).iter() {
        let row = row.value().into_owned();
        let refs = row.draft.images.iter().chain(&row.reply.images);
        named.extend(refs.map(|image| image.key));
    }
    let mut images = write.open_table(DRAFT_IMAGES);
    let unnamed: Vec<ImageKey> = images
        .iter()
        .map(|(key, _)| key.value())
        .filter(|key| !named.contains(key))
        .collect();
    for key in unnamed {
        images.remove(key);
    }
}

/// Tells `chat`, `host`'s mail, each of `records`, and says what they
/// changed for the copy to write ([`Cache::fold`]).
fn folded(host: Host, chat: &mut HostChat, records: &[ChatRecord]) -> Option<Write> {
    let last = records.last()?;
    let mut mail = BTreeSet::new();
    let mut facts = BTreeSet::new();
    let mut joins = BTreeSet::new();
    let mut labels = BTreeSet::new();
    let mut written = Vec::new();
    let mut gone = BTreeSet::new();
    for record in records {
        written.extend(put_away(chat, record));
        // A label renamed or removed comes off the threads that carry it.
        if let ChatEvent::LabelRenamed { from: label, .. }
        | ChatEvent::Label {
            name: label,
            binding: None,
        } = &record.event
        {
            facts.extend(chat.carrying(label));
        }
        // What a record lets go ([`HostChat::tell`]) is the message it
        // names or where that hung, and what that hung under in turn.
        let named = match &record.event {
            ChatEvent::Reparented { message, .. } | ChatEvent::Deleted { message } => {
                chat.message(*message).map(|mail| mail.id)
            }
            _ => None,
        };
        let mut above: Vec<MessageId> = named.into_iter().collect();
        while let Some(parent) = above.last().and_then(|id| chat.message(*id)?.parent) {
            above.push(parent);
        }
        chat.tell(record);
        gone.extend(above.into_iter().filter(|id| chat.message(*id).is_none()));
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
            ChatEvent::Project { .. } | ChatEvent::Standing { .. } | ChatEvent::Retired { .. } => {}
            ChatEvent::Label { name, .. } => {
                labels.insert(name.clone());
            }
            ChatEvent::LabelRenamed { from, to } => {
                labels.insert(from.clone());
                labels.insert(to.clone());
            }
            ChatEvent::Named { thread, .. }
            | ChatEvent::Canvas { thread, .. }
            | ChatEvent::Left { thread, .. }
            | ChatEvent::Tagged { thread, .. } => {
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
        gone: gone
            .into_iter()
            .filter(|id| chat.message(*id).is_none())
            .collect(),
        facts: facts.into_iter().map(|id| (id, chat.facts(id))).collect(),
        joins: joins
            .into_iter()
            .filter_map(|agent| Some((agent, chat.joins_of(agent)?)))
            .collect(),
        labels: labels
            .into_iter()
            .map(|label| {
                let binding = chat.binding(&label).cloned();
                (label, binding)
            })
            .collect(),
        written,
    })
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
    // A flash the fold let go put its words away as it went: a write
    // that names no version names its first.
    let mut gone = HashMap::new();
    for &(id, version) in writes {
        let Some(mail) = log.message(id) else {
            let named = version.unwrap_or(id.0);
            historical.insert((id, named));
            gone.insert((id, named), version);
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
    result.extend(cache.written_mail(endpoint, &historical).into_iter().map(
        |((id, version), written)| {
            let named = gone.get(&(id, version)).copied().unwrap_or(Some(version));
            ((id, named), written)
        },
    ));
    result
}

/// `host`'s mail as the copy in `db` holds it, read through `head`.
pub(crate) fn read_mail(db: &RhoDb, host: EndpointId, head: ChatSeq) -> HostChat {
    let read = db.read();
    let mail = read.open_table(MAIL);
    let facts = read.open_table(FACTS);
    let joins = read.open_table(JOINS);
    let labels = read.open_table(LABELS);
    // Decoding every message is most of reading a long history: the ids
    // are cut into a run for each core.
    let mut ids = mail
        .range((host.0, 0)..=(host.0, u64::MAX))
        .map(|(key, _)| key.value().1);
    let first = ids.next().unwrap_or(0);
    let last = ids.next_back().unwrap_or(first);
    drop(ids);
    let width = (last - first).div_ceil(crate::fold::cores() as u64).max(1);
    let runs: Vec<Vec<(MessageId, Message)>> = std::thread::scope(|scope| {
        let runs: Vec<_> = (first..=last)
            .step_by(width as usize)
            .map(|from| {
                let mail = &mail;
                scope.spawn(move || {
                    mail.range((host.0, from)..=(host.0, from.saturating_add(width - 1)))
                        .map(|(_, mail)| {
                            let mail = mail.value().into_owned();
                            (mail.id, mail)
                        })
                        .collect()
                })
            })
            .collect();
        runs.into_iter()
            .map(|run| run.join().expect("a run of the mail"))
            .collect()
    });
    // One run, which the map is built over in place.
    let mut all = Vec::with_capacity(runs.iter().map(Vec::len).sum());
    for run in runs {
        all.extend(run);
    }
    HostChat::from_heads(
        head,
        all,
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
        labels
            .range((host.0, "")..)
            .take_while(|(key, _)| key.value().0 == host.0)
            .filter_map(|(key, binding)| {
                let name = LabelName::kept(key.value().1).ok()?;
                Some((name, binding.value().into_owned()))
            }),
    )
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{Address, ChatEvent, ContentPart, Directives, UnixMs};

    use super::*;
    use crate::random_log::{Dice, random_log};

    /// A `🔒` draft kept while an entry was pulled into it, as older
    /// builds edited one, reads as its words alone: they stay in the
    /// draft, and nothing is lost (the entry is edited in place now).
    #[test]
    fn a_draft_that_edited_an_entry_keeps_its_words() {
        #[derive(Encode)]
        struct DraftRow {
            text: String,
            pasted: Vec<(usize, usize)>,
            editing: Option<String>,
        }
        let old = DraftRow {
            text: "half".into(),
            pasted: vec![(0, 2)],
            editing: Some("note:0000000000000000000000000000000a".into()),
        };
        let mut bytes = senax_encoder::encode(&old).unwrap();
        let read: super::DraftRow = senax_encoder::decode(&mut bytes).unwrap();
        assert_eq!(
            read.draft(&ImageBytes::new()),
            Draft {
                text: "half".into(),
                pasted: vec![0..2],
                images: Vec::new(),
                ..Draft::default()
            }
        );
    }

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

    fn write_old(db: &rho_db::RhoDb, write: impl FnOnce(&mut rho_db::WriteTxn)) {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let mut txn = db.write().await;
                write(&mut txn);
                txn.commit();
            });
    }

    fn old_outgoing(
        parent: Option<u64>,
        delivery: legacy::OldDelivery,
        words: &str,
    ) -> legacy::Outgoing {
        legacy::Outgoing {
            at: UnixMs(parent.unwrap_or(0) + 100),
            parent: parent.map(|parent| MessageId(ChatSeq(parent))),
            failed_start: None,
            settles: None,
            content: text(words),
            delivery,
            runtime: None,
            mode: None,
            state: crate::outbox::OutgoingState::Queued,
        }
    }

    /// The words an older build kept convert once, none lost: replies and
    /// retries wait as they were; each idea, queued or refused, and the
    /// idea being written are unsent threads of their words, a queued one
    /// still sent as a start to its host. An idea names its project's
    /// label only when the project's name is one the host kept as a
    /// label: `tide` is, `Flaky clock` is not one, and `reef` is not
    /// sure, as `Reef` reads the same.
    #[test]
    fn an_older_builds_words_are_unsent_threads_replies_and_drafts() {
        use legacy::OldDelivery::{Idea, Mail, Retry};
        let (dir, db) = {
            let dir = tempfile::tempdir().unwrap();
            let db = rho_db::client::open(dir.path()).unwrap();
            (dir, db)
        };
        let id = |seq| MessageId(ChatSeq(seq));
        let config = rho_agent_types::ProjectConfig {
            place: rho_agent_types::ProjectPlace("~/src/tide".into()),
            mode: rho_agent_types::ProjectMode::PerIdea,
            runtime: rho_agent_types::RuntimeLabel::parse("sol-high").unwrap(),
        };
        let thread = |seq| ThreadId {
            host: H1,
            message: id(seq),
        };
        let idea = legacy::IdeaDraft {
            address: Some(thread(1).address().to_string()),
            recipient: "tide".into(),
            runtime: Some("sol-low".into()),
            mode: None,
            text: "the idea being written".into(),
        };
        write_old(&db, |write| {
            let mut mail = write.open_table(legacy::MAIL);
            for seq in [1, 2, 3, 4, 5, 6] {
                let mut message = Message::from_record(&record(seq)).unwrap();
                if seq == 5 {
                    message.revision = Revision::Edited {
                        seq: ChatSeq(9),
                        at: UnixMs(9),
                    };
                }
                if seq == 1 {
                    message.content = text("tide\nwhere the tide is");
                }
                mail.insert((H1.0, seq), SenValue::Owned(message));
            }
            drop(mail);
            let mut facts = write.open_table(legacy::FACTS);
            let project = |name: Option<&str>| legacy::Facts {
                name: name.map(Into::into),
                project: Some(config.clone()),
            };
            // 1 is named by its headline.
            facts.insert((H1.0, 1), SenValue::Owned(project(None)));
            facts.insert((H1.0, 2), SenValue::Owned(project(Some("Flaky clock"))));
            facts.insert((H1.0, 3), SenValue::Owned(project(Some("reef"))));
            facts.insert((H1.0, 4), SenValue::Owned(project(Some("Reef"))));
            drop(facts);
            let mut outbox = write.open_table(legacy::OUTBOX);
            let mut put = |client_id, outgoing: legacy::Outgoing| {
                outbox.insert((H1.0, client_id), SenValue::Owned(outgoing));
            };
            put(
                10,
                legacy::Outgoing {
                    runtime: Some(rho_agent_types::RuntimeLabel::parse("sol-high").unwrap()),
                    ..old_outgoing(Some(1), Idea, "check the tide")
                },
            );
            put(
                11,
                legacy::Outgoing {
                    state: crate::outbox::OutgoingState::Refused {
                        reason: "no".into(),
                    },
                    ..old_outgoing(Some(1), Idea, "check it again")
                },
            );
            put(12, old_outgoing(Some(3), Idea, "count the reef"));
            put(13, old_outgoing(Some(2), Idea, "fix the clock"));
            put(
                14,
                legacy::Outgoing {
                    failed_start: Some(id(5)),
                    ..old_outgoing(Some(5), Mail, "yes")
                },
            );
            put(
                15,
                legacy::Outgoing {
                    failed_start: Some(id(8)),
                    ..old_outgoing(Some(6), Retry, "again")
                },
            );
            put(16, old_outgoing(None, Mail, "no thread"));
            drop(outbox);
            let mut drafts = write.open_table(legacy::DRAFTS);
            drafts.insert((H1.0, 0), "a fresh one");
            drafts.insert((H1.0, 6), "under six");
            drafts.insert((H2.0, 3), "");
            drop(drafts);
            write
                .open_table(legacy::IDEA)
                .insert((), SenValue::Owned(idea.clone()));
            write
                .open_table(legacy::FRAME_IDEA_V1)
                .insert((), ("thread:x/1", "the frame's, which chat's replaced"));
            write.open_table(CURSOR_V8).insert(H1.0, 6);
        });
        let cache = Cache::open_on(db.clone()).unwrap();
        let loaded = cache.load();
        assert!(loaded.cursors.is_empty(), "the mail is read again");
        let tide = LabelName::parse("tide").unwrap();
        let model = |model: &str| Directives {
            model: Some(rho_agent_types::RuntimeLabel::parse(model).unwrap()),
            ..Directives::default()
        };
        let mut outbox = loaded.outbox.clone();
        outbox.sort_by_key(|(_, client_id, _)| *client_id);
        let outgoing = |labels: Vec<LabelName>, words: &str, at, delivery| Outgoing {
            at: UnixMs(at),
            labels,
            content: text(words),
            delivery,
            state: crate::outbox::OutgoingState::Queued,
        };
        assert_eq!(
            outbox,
            [
                (
                    H1,
                    10,
                    outgoing(
                        vec![tide.clone()],
                        "check the tide",
                        101,
                        crate::outbox::Delivery::Start {
                            directives: model("sol-high")
                        }
                    )
                ),
                (
                    H1,
                    14,
                    outgoing(
                        Vec::new(),
                        "yes",
                        105,
                        crate::outbox::Delivery::Mail {
                            parent: id(5),
                            settles: Some(rho_agent_types::MessageVersion {
                                message: id(5),
                                version: ChatSeq(9),
                            }),
                        }
                    )
                ),
                (
                    H1,
                    15,
                    outgoing(
                        Vec::new(),
                        "again",
                        106,
                        crate::outbox::Delivery::Retry {
                            thread: id(6),
                            failed_start: id(8),
                            directives: Directives::default(),
                        }
                    )
                ),
            ]
        );
        let unsent: Vec<(Option<u64>, String, Option<ThreadId>, UnsentState)> = {
            let mut unsent: Vec<_> = loaded
                .unsent
                .iter()
                .map(|(id, unsent)| {
                    assert_eq!(unsent.under, None);
                    let kept = (10..=16).contains(&id.0).then_some(id.0);
                    (
                        kept,
                        unsent.draft.text.clone(),
                        unsent.origin,
                        unsent.state.clone(),
                    )
                })
                .collect();
            unsent.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
            unsent
        };
        use UnsentState::{Sending, Writing};
        assert_eq!(
            unsent,
            [
                (
                    None,
                    ":tide :model sol-low the idea being written".into(),
                    Some(thread(1)),
                    Writing
                ),
                (None, "a fresh one".into(), None, Writing),
                (
                    Some(10),
                    ":tide :model sol-high check the tide".into(),
                    Some(thread(1)),
                    Sending(H1)
                ),
                (
                    Some(11),
                    ":tide check it again".into(),
                    Some(thread(1)),
                    Writing
                ),
                (Some(12), "count the reef".into(), Some(thread(3)), Writing),
                (Some(13), "fix the clock".into(), Some(thread(2)), Writing),
                (Some(16), "no thread".into(), None, Writing),
            ]
        );
        assert_eq!(
            loaded.drafts,
            [(
                thread(6),
                Draft {
                    text: "under six".into(),
                    ..Draft::default()
                }
            )]
        );
        let read = db.read();
        for table in [
            "chat3_outbox",
            "chat3_draft",
            "chat_idea_draft_v1",
            "chat8_mail",
            "chat8_cursor",
            "gui_frame_idea_draft_v1",
        ] {
            assert!(!read.has_table(table), "{table}");
        }
        drop(read);
        drop(cache);
        // Opened again: nothing converts twice.
        let again = Cache::open_on(db).unwrap().load();
        assert_eq!(again.unsent.len(), loaded.unsent.len());
        assert_eq!(again.outbox.len(), 3);
        drop(dir);
    }

    const CURSOR_V8: TableDefinition<Host, u64> = TableDefinition::new("chat8_cursor");

    /// The frame's idea draft, on a device that never moved it into chat's
    /// table, converts too; an empty v2 row means the user sent it, so the
    /// v1 draft it replaced never comes back.
    #[test]
    fn the_frames_idea_draft_is_an_unsent_thread_unless_it_was_sent() {
        let written = legacy::IdeaDraft {
            text: "Check the tide".into(),
            ..legacy::IdeaDraft::default()
        };
        for (v2, expected) in [
            (Some(Some(written)), vec!["Check the tide"]),
            (Some(None), vec![]),
            (None, vec!["An older thought"]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let db = rho_db::client::open(dir.path()).unwrap();
            write_old(&db, |write| {
                write
                    .open_table(legacy::FRAME_IDEA_V1)
                    .insert((), ("thread:lab/9", "An older thought"));
                if let Some(v2) = &v2 {
                    write
                        .open_table(legacy::FRAME_IDEA_V2)
                        .insert((), SenValue::borrowed(v2));
                }
            });
            let loaded = Cache::open_on(db.clone()).unwrap().load();
            let words: Vec<_> = loaded
                .unsent
                .iter()
                .map(|(_, unsent)| unsent.draft.text.as_str())
                .collect();
            assert_eq!(words, expected, "{v2:?}");
            assert!(!db.read().has_table(legacy::FRAME_IDEA_V2.name()));
        }
    }

    /// The mail, labels, cursor, outbox, drafts and unsent threads come
    /// back as written; a reset drops one host's mail, labels and cursor
    /// and leaves the other's, and the user's words.
    #[test]
    fn the_copy_reads_back_what_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let cache = Cache::open_on(db.clone()).unwrap();
        let (mut one, mut two) = (HostChat::default(), HostChat::default());
        let label = |seq, name: &str, binding| ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq),
            event: ChatEvent::Label {
                name: LabelName::parse(name).unwrap(),
                binding,
            },
        };
        cache.fold(
            H1,
            &mut one,
            &[
                record(1),
                record(2),
                label(3, "tide", Some(LabelBinding::Tag)),
                label(4, "reef", Some(LabelBinding::Tag)),
                ChatRecord {
                    seq: ChatSeq(5),
                    at: UnixMs(5),
                    event: ChatEvent::Tagged {
                        thread: MessageId(ChatSeq(1)),
                        labels: vec![LabelName::parse("tide").unwrap()],
                    },
                },
            ],
        );
        cache.fold(
            H2,
            &mut two,
            &[record(1), label(2, "tide", Some(LabelBinding::Tag))],
        );
        cache.fold(
            H1,
            &mut one,
            &[
                label(6, "reef", None),
                ChatRecord {
                    seq: ChatSeq(7),
                    at: UnixMs(7),
                    event: ChatEvent::LabelRenamed {
                        from: LabelName::parse("tide").unwrap(),
                        to: LabelName::parse("org/tide").unwrap(),
                    },
                },
            ],
        );
        let outgoing = Outgoing {
            at: UnixMs(5),
            labels: vec![LabelName::parse("tide").unwrap()],
            content: text("hi"),
            delivery: crate::outbox::Delivery::Retry {
                thread: MessageId(ChatSeq(2)),
                failed_start: MessageId(ChatSeq(1)),
                directives: Directives::default(),
            },
            state: crate::outbox::OutgoingState::Refused {
                reason: "target was removed".into(),
            },
        };
        cache.write_outbox(H1, Kept::Put(7, outgoing.clone()));
        cache.write_outbox(H1, Kept::Put(8, outgoing.clone()));
        cache.write_outbox(H1, Kept::Gone(8));
        let thread = |message| ThreadId {
            host: H1,
            message: MessageId(ChatSeq(message)),
        };
        let draft = |words: &str, pasted: Vec<std::ops::Range<usize>>| Draft {
            text: words.into(),
            pasted,
            images: Vec::new(),
            ..Draft::default()
        };
        cache.write_draft(
            &thread(1).address(),
            draft("pasted here", vec![0..6, 7..11]),
        );
        cache.write_draft(&thread(2).address(), draft("under two", Vec::new()));
        cache.write_draft(&thread(2).address(), Draft::default());
        let note = LocalThreadId::from_rest(&format!("{:032x}", 5)).unwrap();
        let local = draft("a private one", vec![0..1, 2..7]);
        cache.write_local_draft(note, local.clone());
        let other = LocalThreadId::from_rest(&format!("{:032x}", 6)).unwrap();
        cache.write_local_draft(other, draft("gone", Vec::new()));
        cache.write_local_draft(other, Draft::default());
        let sent = Unsent {
            state: UnsentState::Sending(H2),
            draft: Draft {
                text: ":tide fix it".into(),
                ..Draft::default()
            },
            ..Unsent::new(Some(thread(1)), Some(thread(2)))
        };
        cache.write_unsent(UnsentId(3), Some(sent.clone()));
        cache.write_unsent(UnsentId(4), Some(Unsent::new(None, None)));
        cache.write_unsent(UnsentId(4), None);
        // Refused, it says why through a restart, its words apart from
        // what was written after them.
        let refused = Unsent {
            state: UnsentState::Refused("no label tide".into()),
            reply: draft("and then", Vec::new()),
            ..Unsent::new(None, None)
        };
        cache.write_unsent(UnsentId(5), Some(refused.clone()));
        cache.flush();

        let loaded = cache.load();
        let mut cursors = loaded.cursors.clone();
        cursors.sort();
        assert_eq!(cursors, [(H1, ChatSeq(7)), (H2, ChatSeq(2))]);
        assert_eq!(loaded.outbox, [(H1, 7, outgoing.clone())]);
        assert!(
            crate::outbox::Outbox::load(loaded.outbox)
                .next(H1)
                .is_none(),
            "restarting must not retry a refusal",
        );
        assert_eq!(
            loaded.drafts,
            [(thread(1), draft("pasted here", vec![0..6, 7..11]))]
        );
        let mut local_drafts = loaded.local_drafts.clone();
        local_drafts.sort_by_key(|(thread, _)| *thread);
        assert_eq!(local_drafts, [(note, local)]);
        let mut unsent = loaded.unsent.clone();
        unsent.sort_by_key(|(id, _)| id.0);
        assert_eq!(unsent, [(UnsentId(3), sent), (UnsentId(5), refused)]);
        let ids = |chat: &HostChat| chat.messages().map(|mail| mail.id.0.0).collect::<Vec<_>>();
        let labels = |chat: &HostChat| {
            chat.labels()
                .map(|(name, _)| name.as_str().to_owned())
                .collect::<Vec<_>>()
        };
        let read = read_mail(&db, H1, ChatSeq(7));
        assert_eq!(ids(&read), [1, 2]);
        assert_eq!(labels(&read), ["org/tide"]);
        assert_eq!(
            read.labels_of(MessageId(ChatSeq(1))),
            one.labels_of(MessageId(ChatSeq(1)))
        );
        assert_eq!(read.clone().untouched(), one.clone().untouched());

        cache.reset(H1);
        cache.flush();
        let read = read_mail(&db, H1, ChatSeq(7));
        assert!(ids(&read).is_empty());
        assert!(labels(&read).is_empty());
        assert_eq!(cache.load().cursors, [(H2, ChatSeq(2))]);
        assert_eq!(labels(&read_mail(&db, H2, ChatSeq(2))), ["tide"]);
        assert_eq!(cache.load().unsent.len(), 2, "the user's words stay");
        drop(cache);
        // Opened again on the same file: the tables are the same shape, so
        // nothing is dropped.
        let _cache = Cache::open_on(db.clone()).unwrap();
        assert_eq!(ids(&read_mail(&db, H2, ChatSeq(2))), [1]);
    }

    /// A draft's images come back with it, an image's bytes written once
    /// however often its words are; once no draft or unsent thread names
    /// an image, sent or let go, the copy lets its bytes go as it opens.
    #[test]
    fn a_drafts_images_are_kept_with_it_and_go_once_no_draft_names_them() {
        let (_dir, db, cache) = open();
        let thread = |message| ThreadId {
            host: H1,
            message: MessageId(ChatSeq(message)),
        };
        let image = |byte: u8| DraftImage::new("image/png".into(), vec![byte; 3].into());
        let pictured = |text: &str, images: Vec<DraftImage>| Draft {
            text: text.into(),
            images,
            ..Draft::default()
        };
        // Written on every letter, the same image is kept once.
        for text in ["l", "lo", "loo", "look"] {
            cache.write_draft(
                &thread(1).address(),
                pictured(text, vec![image(1), image(2)]),
            );
        }
        let kept = pictured("look", vec![image(1), image(2)]);
        // An image alone is a draft; the same bytes in two drafts are one.
        let alone = pictured("", vec![image(3), image(1)]);
        cache.write_draft(&thread(2).address(), alone.clone());
        // Sent: no draft names its image.
        cache.write_draft(&thread(3).address(), pictured("gone", vec![image(4)]));
        cache.write_draft(&thread(3).address(), Draft::default());
        // An unsent thread's images, written and written after it was
        // sent, are kept; one let go names none.
        let mut unsent = Unsent {
            state: UnsentState::Sending(H2),
            reply: pictured("and", vec![image(7)]),
            ..Unsent::new(None, None)
        };
        unsent.draft.images = vec![image(5)];
        cache.write_unsent(UnsentId(1), Some(unsent.clone()));
        let mut gone = Unsent::new(None, None);
        gone.draft.images = vec![image(6)];
        cache.write_unsent(UnsentId(2), Some(gone));
        cache.write_unsent(UnsentId(2), None);
        cache.flush();
        let held = |db: &rho_db::RhoDb| -> Vec<u8> {
            let read = db.read();
            let table = read.open_table(DRAFT_IMAGES);
            let mut first: Vec<u8> = table.iter().map(|(_, data)| data.value()[0]).collect();
            first.sort();
            first
        };
        assert_eq!(held(&db), [1, 2, 3, 4, 5, 6, 7], "each once");

        let mut loaded = cache.load();
        loaded.drafts.sort_by_key(|(thread, _)| *thread);
        assert_eq!(
            loaded.drafts,
            [(thread(1), kept.clone()), (thread(2), alone.clone())]
        );
        assert_eq!(loaded.drafts[0].1.images[1].data()[..], [2, 2, 2]);
        assert_eq!(loaded.unsent, [(UnsentId(1), unsent.clone())]);
        drop(cache);

        let cache = Cache::open_on(db.clone()).unwrap();
        assert_eq!(held(&db), [1, 2, 3, 5, 7], "what no draft names goes");
        let mut loaded = cache.load();
        loaded.drafts.sort_by_key(|(thread, _)| *thread);
        assert_eq!(loaded.drafts, [(thread(1), kept), (thread(2), alone)]);
        assert_eq!(loaded.unsent, [(UnsentId(1), unsent)]);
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

    #[test]
    fn migrate_legacy_hosts_matches_first_message_and_moves_outbox_drafts_and_unsent() {
        let dir = tempfile::tempdir().unwrap();
        let db = RhoDb::open(dir.path().join("client.redb"));
        let old = EndpointId([0x11; 32]);
        let new = EndpointId([0x22; 32]);

        let first = ChatRecord {
            seq: ChatSeq(1),
            at: UnixMs(1_700_000_000_000),
            event: ChatEvent::Posted {
                parent: None,
                retry_of: None,
                thread_reply: None,
                from: Address::User,
                voice: Voice::Message,
                content: vec![ContentPart::Text {
                    text: "hello world".into(),
                }],
            },
        };
        let cache = Cache::open_on(db.clone()).unwrap();
        let mut old_chat = HostChat::default();
        cache.fold(old, &mut old_chat, std::slice::from_ref(&first));
        let mut new_chat = HostChat::default();
        cache.fold(new, &mut new_chat, std::slice::from_ref(&first));

        let queued = Outgoing {
            at: UnixMs(1_700_000_001_000),
            labels: Vec::new(),
            content: vec![ContentPart::Text {
                text: "stuck reply".into(),
            }],
            delivery: crate::outbox::Delivery::Mail {
                parent: MessageId(ChatSeq(1)),
                settles: None,
            },
            state: crate::outbox::OutgoingState::Queued,
        };
        cache.write_outbox(old, Kept::Put(42, queued));
        let old_thread = ThreadId {
            host: old,
            message: MessageId(ChatSeq(1)),
        };
        let new_thread = ThreadId {
            host: new,
            message: MessageId(ChatSeq(1)),
        };
        cache.write_draft(
            &old_thread.address(),
            Draft {
                text: "unsent draft".into(),
                ..Draft::default()
            },
        );
        cache.write_unsent(
            UnsentId(9),
            Some(Unsent {
                at: UnixMs(1_700_000_002_000),
                draft: Draft {
                    text: "new thread".into(),
                    ..Draft::default()
                },
                origin: Some(old_thread),
                under: Some(old_thread),
                state: UnsentState::Sending(old),
                reply: Draft::default(),
            }),
        );
        cache.flush();
        drop(cache);

        let migrated = migrate_legacy_hosts(&db, &[new]);
        assert_eq!(migrated, vec![(old, new)]);

        // Address::parse now rewrites old host addresses to new.
        assert_eq!(
            rho_dealer::Address::parse(&old_thread.address().to_string()),
            Some(new_thread.address())
        );

        let cache = Cache::open_on(db.clone()).unwrap();
        let loaded = cache.load();
        assert_eq!(loaded.cursors, vec![(new, ChatSeq(1))]);
        assert_eq!(loaded.outbox.len(), 1);
        assert_eq!(loaded.outbox[0].0, new);
        assert_eq!(loaded.outbox[0].1, 42);
        assert_eq!(loaded.drafts.len(), 1);
        assert_eq!(loaded.drafts[0].0, new_thread);
        assert_eq!(loaded.drafts[0].1.text, "unsent draft");
        assert_eq!(loaded.unsent.len(), 1);
        assert_eq!(loaded.unsent[0].1.origin, Some(new_thread));
        assert_eq!(loaded.unsent[0].1.under, Some(new_thread));
        assert_eq!(loaded.unsent[0].1.state, UnsentState::Sending(new));
    }
}
