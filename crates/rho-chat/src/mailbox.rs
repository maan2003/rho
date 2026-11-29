//! Mail for a window that is not the frame's: each attached host's log
//! folded into its forest, the disk copy it starts from, the user's
//! drafts, and replies delivered through the outbox. Nothing here draws or
//! runs: a delivery is handed back as a [`Delivery`] for the caller to
//! await on any executor, and its answer comes back through
//! [`Mailbox::delivered`].
//!
//! This is the delivery `ui::ChatSystem` does for rho-gui, without gpui and
//! for plain replies only: no ideas or retries of failed starts. Project
//! commands ask the host through [`Mailbox::call`].
//! What the mail claims of the user's attention is [`Mailbox::claims`].

use std::collections::HashMap;
use std::sync::Arc;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::future::BoxFuture;
use jiff::Timestamp;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agent_types::{
    ContentPart, EndpointId, MessageId, ProjectConfig, RuntimeCatalogue, UnixMs,
};
use rho_dealer::facts::Seen;
use rho_dealer::{Claim, Marks};
use rho_rpc::protocol::Answer;

use crate::cache::Cache;
use crate::fold::HostChat;
use crate::names::ProjectNames;
use crate::outbox::{self, Outbox, Outgoing, OutgoingState};
use crate::protocol::Post;
use crate::stream::{Cursors, MailEvent, MailStream};
use crate::{ThreadId, cards};

/// One attached host: what the user calls it, how to reach it, and whose
/// log it carries once its session has said.
struct Slot {
    name: String,
    link: Link,
    endpoint: Option<EndpointId>,
    /// The runtimes the host offers, once its session said hello.
    runtimes: Option<RuntimeCatalogue>,
}

pub struct Mailbox {
    cache: Cache,
    cursors: Cursors,
    logs: HashMap<EndpointId, HostChat>,
    hosts: HashMap<HostId, Slot>,
    outbox: Outbox,
    /// The replies the outbox kept on disk, until the logs they answer
    /// are read in.
    unsent: Option<Vec<(EndpointId, u64, Outgoing)>>,
    drafts: HashMap<(EndpointId, Option<MessageId>), String>,
    events: UnboundedSender<MailEvent>,
}

/// The logs on disk, not yet folded.
pub struct Unread {
    db: rho_db::RhoDb,
    hosts: Vec<EndpointId>,
}

/// Every host's log, folded.
pub struct Logs(HashMap<EndpointId, HostChat>);

impl Unread {
    /// Folds every host's log: the slow part of opening, for any thread.
    pub fn read(self) -> Logs {
        let mut logs = HashMap::new();
        for endpoint in self.hosts {
            let mut chat = HostChat::default();
            for record in crate::cache::read_log(&self.db, endpoint) {
                chat.tell(&record);
            }
            logs.insert(endpoint, chat);
        }
        Logs(logs)
    }
}

/// A post on its way to `endpoint`. Await `answer` and hand it to
/// [`Mailbox::delivered`].
pub struct Delivery {
    pub endpoint: EndpointId,
    pub answer: BoxFuture<'static, anyhow::Result<Answer<MessageId>>>,
}

impl Mailbox {
    /// The mail as the copy in `db` holds it, and the receiver every
    /// host's session reports to: each of its events goes to
    /// [`Self::heard`].
    pub fn open(db: rho_db::RhoDb) -> std::io::Result<(Self, UnboundedReceiver<MailEvent>)> {
        let (mut mailbox, unread, incoming) = Self::start(db)?;
        mailbox.read_in(unread.read());
        Ok((mailbox, incoming))
    }

    /// [`Self::open`] in two steps, for a window that must draw before
    /// the logs are folded, which takes seconds on a long history. The
    /// mailbox starts with the cursors, drafts and outbox, so hosts can
    /// attach with their streams at once; [`Unread::read`] folds the logs
    /// on any thread, and [`Self::read_in`] hands them in. Until then it
    /// holds no thread, and the caller keeps the session's events (they
    /// wait in the receiver) for after.
    pub fn start(
        db: rho_db::RhoDb,
    ) -> std::io::Result<(Self, Unread, UnboundedReceiver<MailEvent>)> {
        let cache = Cache::open_on(db.clone())?;
        let loaded = cache.load();
        let unread = Unread {
            db,
            hosts: loaded
                .cursors
                .iter()
                .map(|(endpoint, _)| *endpoint)
                .collect(),
        };
        let drafts = loaded
            .drafts
            .into_iter()
            .map(|(endpoint, parent, text)| ((endpoint, parent), text))
            .collect();
        let (events, incoming) = unbounded();
        let mailbox = Self {
            cache,
            cursors: Cursors::new(loaded.cursors),
            logs: HashMap::new(),
            hosts: HashMap::new(),
            outbox: Outbox::load(Vec::new()),
            unsent: Some(loaded.outbox),
            drafts,
            events,
        };
        Ok((mailbox, unread, incoming))
    }

    /// Takes the logs [`Unread::read`] folded, and the replies the outbox
    /// kept, which name the messages they answer as those logs do.
    pub fn read_in(&mut self, Logs(logs): Logs) {
        let Some(unsent) = self.unsent.take() else {
            debug_assert!(false, "the logs were read in twice");
            return;
        };
        self.logs = logs;
        let logs = &self.logs;
        self.outbox = Outbox::load(
            unsent
                .into_iter()
                .map(|(host, client_id, mut outgoing)| {
                    outgoing.import_addressed(|message| {
                        logs.get(&host)
                            .and_then(|chat| chat.message(message))
                            .map_or(message.0, |mail| mail.version().0)
                    });
                    (host, client_id, outgoing)
                })
                .collect(),
        );
    }

    /// Whether the logs are in ([`Self::read_in`]).
    pub fn is_read(&self) -> bool {
        self.unsent.is_none()
    }

    /// The streams a newly attached host carries: its mail session.
    pub fn streams(&mut self, host: HostId, name: &str, link: &Link) -> Vec<Arc<dyn HostStream>> {
        self.hosts.insert(
            host,
            Slot {
                name: name.to_owned(),
                link: link.clone(),
                endpoint: None,
                runtimes: None,
            },
        );
        vec![Arc::new(MailStream::new(
            host,
            self.cursors.clone(),
            self.events.clone(),
        ))]
    }

    /// What one host's session said. Returns the post to deliver next,
    /// when this freed one to go.
    pub fn heard(&mut self, event: MailEvent) -> Option<Delivery> {
        match event {
            MailEvent::Hello {
                host,
                endpoint,
                fresh,
                runtimes,
                ..
            } => {
                if let Some(slot) = self.hosts.get_mut(&host) {
                    slot.endpoint = Some(endpoint);
                    slot.runtimes = Some(runtimes);
                }
                if fresh {
                    self.cache.reset(endpoint);
                    self.logs.insert(endpoint, HostChat::default());
                }
                self.logs.entry(endpoint).or_default();
                self.next_delivery(endpoint)
            }
            MailEvent::Records { host, records } => {
                let endpoint = self.endpoint_of(host)?;
                let chat = self.logs.entry(endpoint).or_default();
                for record in &records {
                    chat.tell(record);
                }
                if let Some(last) = records.last() {
                    self.cursors.advance(endpoint, last.seq);
                }
                self.cache.write_records(endpoint, records);
                self.finish_posted(endpoint)
            }
            MailEvent::Work { host, threads } => {
                let endpoint = self.endpoint_of(host)?;
                self.logs.entry(endpoint).or_default().set_work(threads);
                None
            }
            MailEvent::Closed { host } => {
                let endpoint = self.endpoint_of(host)?;
                if let Some(chat) = self.logs.get_mut(&endpoint) {
                    chat.set_work(Vec::new());
                }
                None
            }
        }
    }

    /// Lets a detached host's mail go: its log, and how far it was read,
    /// come back from the host when it is attached again. Drafts and
    /// unsent replies stay. The identity of its log, when it had said it.
    pub fn detached(&mut self, host: HostId) -> Option<EndpointId> {
        let endpoint = self.hosts.remove(&host)?.endpoint?;
        self.logs.remove(&endpoint);
        self.cursors.reset(endpoint);
        self.cache.reset(endpoint);
        Some(endpoint)
    }

    /// The attached host that carries `endpoint`'s log.
    pub fn host_of(&self, endpoint: EndpointId) -> Option<HostId> {
        self.hosts
            .iter()
            .find(|(_, slot)| slot.endpoint == Some(endpoint))
            .map(|(host, _)| *host)
    }

    /// The log a host carries, once its session has said.
    pub fn endpoint_of(&self, host: HostId) -> Option<EndpointId> {
        self.hosts.get(&host).and_then(|slot| slot.endpoint)
    }

    /// Every host whose log is held, with what the user calls it: the
    /// name it is attached under, or its identity once detached.
    pub fn hosts(&self) -> Vec<(EndpointId, String)> {
        let mut hosts: Vec<_> = self
            .logs
            .keys()
            .map(|endpoint| (*endpoint, self.host_name(*endpoint)))
            .collect();
        hosts.sort_by(|a, b| a.1.cmp(&b.1));
        hosts
    }

    pub fn host_name(&self, endpoint: EndpointId) -> String {
        self.hosts
            .values()
            .find(|slot| slot.endpoint == Some(endpoint))
            .map_or_else(|| endpoint.to_string(), |slot| slot.name.clone())
    }

    /// The runtimes the host with that identity offers, while it is
    /// attached and its session has said hello.
    pub fn runtime_catalogue(&self, endpoint: EndpointId) -> Option<&RuntimeCatalogue> {
        self.hosts
            .values()
            .find(|slot| slot.endpoint == Some(endpoint))?
            .runtimes
            .as_ref()
    }

    pub fn chat(&self, endpoint: EndpointId) -> Option<&HostChat> {
        self.logs.get(&endpoint)
    }

    /// A project's address as the window shows it: its name, with the
    /// host's when another host has a project of that name.
    pub fn project_address(&self, root: ThreadId) -> Option<String> {
        let project = self.chat(root.host)?.project(root.message)?;
        Some(
            self.project_names()
                .address(&project.name, &self.host_name(root.host)),
        )
    }

    /// The project `thread` is in: the project at its root, when the
    /// root is one. A project's own thread is in itself.
    pub fn project_of(&self, thread: ThreadId) -> Option<ThreadId> {
        let chat = self.chat(thread.host)?;
        chat.message(thread.message)?;
        let root = chat.root_of(thread.message);
        chat.project(root)?;
        Some(ThreadId {
            host: thread.host,
            message: root,
        })
    }

    /// A project's settings, as its host's log says them.
    pub fn project_config(&self, root: ThreadId) -> Option<ProjectConfig> {
        Some(self.chat(root.host)?.project(root.message)?.config)
    }

    /// The project an address names, on an attached host: `tide@lab` on
    /// the host this window calls `lab`, or a bare `tide` while one host
    /// alone has a project of that name.
    pub fn project_named(&self, address: &str) -> Option<ThreadId> {
        let (name, alias) = crate::names::split(address.trim());
        if alias.is_none() && self.project_names().is_shared(name) {
            return None;
        }
        let mut found = self.hosts.values().filter_map(|slot| {
            if alias.is_some_and(|alias| !slot.name.eq_ignore_ascii_case(alias)) {
                return None;
            }
            let host = slot.endpoint?;
            let message = self.chat(host)?.root_named(name)?;
            Some(ThreadId { host, message })
        });
        let project = found.next()?;
        found.next().is_none().then_some(project)
    }

    /// Every live project on an attached host, by its address, which
    /// names it: of roots with the same name on a host, only the newest.
    pub fn projects(&self) -> Vec<(ThreadId, String)> {
        let names = self.project_names();
        let mut projects: Vec<(ThreadId, String)> = self
            .hosts
            .values()
            .filter_map(|slot| Some((slot.endpoint?, slot.name.as_str())))
            .filter_map(|(host, alias)| Some((host, alias, self.chat(host)?)))
            .flat_map(|(host, alias, chat)| {
                let names = &names;
                chat.roots().iter().filter_map(move |&message| {
                    if chat.is_retired(message) {
                        return None;
                    }
                    let project = chat.project(message)?;
                    let thread = ThreadId { host, message };
                    let qualified = crate::names::qualified(&project.name, alias);
                    (self.project_named(&qualified) == Some(thread))
                        .then(|| (thread, names.address(&project.name, alias)))
                })
            })
            .collect();
        projects.sort_by(|a, b| a.1.cmp(&b.1));
        projects
    }

    fn project_names(&self) -> ProjectNames {
        ProjectNames::new(
            self.hosts()
                .iter()
                .filter_map(|(endpoint, _)| self.chat(*endpoint)),
        )
    }

    /// One call to the mail service of the host that carries
    /// `endpoint`'s log; `None` while no attached host does.
    pub fn call<C>(
        &self,
        endpoint: EndpointId,
        call: C,
    ) -> Option<impl Future<Output = anyhow::Result<C::Reply>> + Send + 'static + use<C>>
    where
        C: rho_rpc::protocol::Call + Send + 'static,
        C::Reply: Send + 'static,
    {
        let slot = self
            .hosts
            .values()
            .find(|slot| slot.endpoint == Some(endpoint))?;
        Some(
            slot.link
                .run(move |dialer| async move { crate::stream::call(&dialer, call).await }),
        )
    }

    /// What each write an agent's transcript names said, and to whom
    /// ([`crate::cache::written_mail`]).
    pub fn written_mail(
        &self,
        endpoint: EndpointId,
        writes: &std::collections::HashSet<(MessageId, Option<rho_agent_types::ChatSeq>)>,
    ) -> HashMap<(MessageId, Option<rho_agent_types::ChatSeq>), crate::cache::WrittenMail> {
        let Some(log) = self.chat(endpoint) else {
            return HashMap::new();
        };
        crate::cache::written_mail(log, &self.cache, endpoint, writes)
    }

    pub fn draft(&self, thread: ThreadId) -> &str {
        self.drafts
            .get(&(thread.host, Some(thread.message)))
            .map_or("", String::as_str)
    }

    pub fn set_draft(&mut self, thread: ThreadId, text: String) {
        let key = (thread.host, Some(thread.message));
        self.cache.write_draft(key.0, key.1, text.clone());
        if text.is_empty() {
            self.drafts.remove(&key);
        } else {
            self.drafts.insert(key, text);
        }
    }

    /// What the user wrote in `thread` that its host has not logged yet,
    /// oldest first.
    pub fn local_in(&self, thread: ThreadId) -> Vec<&Outgoing> {
        self.outbox.local_under(thread.host, Some(thread.message))
    }

    /// Every thread on every host that wants the user, as a claim each
    /// (`cards::claims`). A reply still in the outbox settles its thread
    /// as a logged one does.
    pub fn claims(&self, marks: &Marks, now: Timestamp) -> Vec<Claim> {
        let hosts = self.hosts();
        let names = ProjectNames::new(
            hosts
                .iter()
                .filter_map(|(endpoint, _)| self.chat(*endpoint)),
        );
        let mut claims = Vec::new();
        for (endpoint, name) in &hosts {
            let Some(chat) = self.chat(*endpoint) else {
                continue;
            };
            let host = cards::Host {
                endpoint: *endpoint,
                chat,
                name,
                names: &names,
            };
            claims.extend(cards::claims(
                &host,
                marks,
                now,
                None,
                self.outbox.settlements(*endpoint),
            ));
        }
        claims
    }

    /// Writes `text` in `thread`: it goes in the outbox, onto disk, and to
    /// the host as soon as nothing else of the host's is on its way. The
    /// thread's draft is spent. `seen` is how far the user had read the
    /// thread when they wrote, as a card says it: the reply settles every
    /// ping in view (`deal.a reply settles the card`).
    pub fn reply(
        &mut self,
        thread: ThreadId,
        text: String,
        seen: Option<Seen>,
    ) -> Option<Delivery> {
        let parent = Some(thread.message);
        let settles =
            seen.and_then(|seen| cards::answered(self.chat(thread.host)?, thread.message, seen));
        let (_, kept) = self.outbox.keep(
            thread.host,
            rand::random(),
            Outgoing {
                at: UnixMs::now(),
                parent,
                failed_start: None,
                settles,
                content: vec![ContentPart::Text { text }],
                delivery: outbox::Delivery::Mail,
                runtime: None,
                mode: None,
                state: OutgoingState::Queued,
            },
        );
        let project = self
            .chat(thread.host)
            .map(|chat| chat.root_of(thread.message))
            .filter(|root| {
                self.chat(thread.host)
                    .is_some_and(|chat| chat.is_project(*root))
            });
        self.cache.write_outbox(thread.host, kept, project);
        self.set_draft(thread, String::new());
        self.next_delivery(thread.host)
    }

    /// The host answered a delivery, or could not be reached. Returns the
    /// next post to deliver, if this freed one to go.
    pub fn delivered(
        &mut self,
        endpoint: EndpointId,
        answer: anyhow::Result<Answer<MessageId>>,
    ) -> Option<Delivery> {
        match answer {
            Ok(Answer::Done(message)) => {
                self.outbox.posted(endpoint, message);
                self.finish_posted(endpoint)
            }
            Ok(Answer::Failed { reason }) => {
                let (_, kept) = self.outbox.refuse(endpoint, reason);
                self.cache.write_outbox(endpoint, kept, None);
                self.next_delivery(endpoint)
            }
            Err(error) => {
                // Not a refusal: the same client id goes again when the
                // host is back, and the host logs it once.
                tracing::debug!(%error, "a reply waits for its host");
                self.outbox.failed(endpoint);
                None
            }
        }
    }

    /// The local copy of a posted reply goes once the host's log holds
    /// it; a receipt and the log entry arrive in either order.
    fn finish_posted(&mut self, endpoint: EndpointId) -> Option<Delivery> {
        let message = self.outbox.receipt(endpoint)?;
        self.chat(endpoint)?.message(message)?;
        let (_, _, kept) = self.outbox.answered(endpoint)?;
        self.cache.write_outbox(endpoint, kept, None);
        self.next_delivery(endpoint)
    }

    /// The host's oldest unsent reply, unless one is on its way.
    fn next_delivery(&mut self, endpoint: EndpointId) -> Option<Delivery> {
        let link = self
            .hosts
            .values()
            .find(|slot| slot.endpoint == Some(endpoint))?
            .link
            .clone();
        let (client_id, outgoing) = self.outbox.next(endpoint)?;
        assert_eq!(
            outgoing.delivery,
            outbox::Delivery::Mail,
            "a mailbox queues only replies"
        );
        let post = Post {
            client_id,
            parent: outgoing.parent,
            settles: outgoing.settles,
            content: outgoing.content,
        };
        Some(Delivery {
            endpoint,
            answer: Box::pin(
                link.run(move |dialer| async move { crate::stream::query(&dialer, post).await }),
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{
        Address, ChatEvent, ChatRecord, ChatSeq, ProjectConfig, ProjectId, ProjectMode,
        ProjectPlace, RuntimeCatalogue, RuntimeLabel, Voice,
    };

    use super::*;

    const HOST: HostId = HostId(0);
    const ENDPOINT: EndpointId = EndpointId([4; 32]);
    const THREAD: ThreadId = ThreadId {
        host: ENDPOINT,
        message: MessageId(ChatSeq(2)),
    };

    fn record(seq: u64, event: ChatEvent) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq * 1000),
            event,
        }
    }

    fn posted(seq: u64, parent: Option<u64>, from: Address, text: &str) -> ChatRecord {
        record(
            seq,
            ChatEvent::Posted {
                parent: parent.map(|parent| MessageId(ChatSeq(parent))),
                retry_of: None,
                thread_reply: None,
                from,
                voice: Voice::Message,
                content: vec![ContentPart::Text { text: text.into() }],
            },
        )
    }

    /// What runtimes an agent may switch to is the host's word, from its
    /// hello; a host that has not said hello offers none.
    #[test]
    fn the_runtimes_are_what_the_host_said_in_its_hello() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HOST, "lab", &Link::detached());
        assert!(mailbox.runtime_catalogue(ENDPOINT).is_none());
        mailbox.heard(MailEvent::Hello {
            host: HOST,
            endpoint: ENDPOINT,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert_eq!(
            mailbox.runtime_catalogue(ENDPOINT),
            Some(&RuntimeCatalogue::host())
        );
    }

    /// A mailbox attached to one host whose session has said hello, with
    /// a project (1) and a thread in it (2).
    fn attached(dir: &std::path::Path) -> Mailbox {
        let db = rho_db::client::open(dir).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HOST, "lab", &Link::detached());
        let first = mailbox.heard(MailEvent::Hello {
            host: HOST,
            endpoint: ENDPOINT,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert!(first.is_none(), "nothing to send yet");
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![
                posted(1, None, Address::User, "reef"),
                record(
                    3,
                    ChatEvent::Project {
                        project: ProjectId(MessageId(ChatSeq(1))),
                        config: ProjectConfig {
                            place: ProjectPlace::parse("/tmp/reef").unwrap(),
                            mode: ProjectMode::One,
                            runtime: RuntimeLabel::default(),
                        },
                    },
                ),
                posted(2, Some(1), Address::User, "a thread"),
            ],
        });
        mailbox
    }

    /// A second host, `box`, with projects `reef` (1), `kelp` (3) and a
    /// newer `kelp` (5) with a thread (10, 11) in it, and `old` (7),
    /// which the user retired.
    fn attach_box(mailbox: &mut Mailbox) -> EndpointId {
        let host = HostId(1);
        let endpoint = EndpointId([5; 32]);
        mailbox.streams(host, "box", &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host,
            endpoint,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        let project = |seq: u64| {
            record(
                seq + 1,
                ChatEvent::Project {
                    project: ProjectId(MessageId(ChatSeq(seq))),
                    config: ProjectConfig {
                        place: ProjectPlace::parse("/srv").unwrap(),
                        mode: ProjectMode::PerIdea,
                        runtime: RuntimeLabel::default(),
                    },
                },
            )
        };
        mailbox.heard(MailEvent::Records {
            host,
            records: vec![
                posted(1, None, Address::User, "reef"),
                project(1),
                posted(3, None, Address::User, "kelp"),
                project(3),
                posted(5, None, Address::User, "kelp"),
                project(5),
                posted(7, None, Address::User, "old"),
                project(7),
                record(
                    9,
                    ChatEvent::Retired {
                        project: ProjectId(MessageId(ChatSeq(7))),
                    },
                ),
                posted(10, Some(5), Address::User, "an idea"),
                posted(11, Some(10), Address::User, "a reply to it"),
            ],
        });
        endpoint
    }

    /// A name two hosts share answers only with its host; a name one
    /// host has twice answers with its newest; a retired project is not
    /// offered.
    #[test]
    fn projects_are_named_as_the_window_shows_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let lab_reef = ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(1)),
        };
        assert_eq!(mailbox.project_named("reef"), Some(lab_reef));
        let boxed = attach_box(&mut mailbox);
        let on_box = |seq| ThreadId {
            host: boxed,
            message: MessageId(ChatSeq(seq)),
        };
        assert_eq!(mailbox.project_named("reef"), None, "two hosts have it");
        assert_eq!(mailbox.project_named("reef@LAB"), Some(lab_reef));
        assert_eq!(mailbox.project_named(" reef @ box "), Some(on_box(1)));
        assert_eq!(mailbox.project_named("kelp"), Some(on_box(5)));
        assert_eq!(mailbox.project_named("kelp@lab"), None);
        assert_eq!(
            mailbox.projects(),
            [
                (on_box(5), "kelp".to_owned()),
                (on_box(1), "reef@box".to_owned()),
                (lab_reef, "reef@lab".to_owned()),
            ]
        );
        assert_eq!(mailbox.project_of(on_box(11)), Some(on_box(5)));
        assert_eq!(mailbox.project_of(on_box(5)), Some(on_box(5)));
        assert_eq!(mailbox.project_of(on_box(4)), None, "no message 4");
        assert_eq!(
            mailbox.project_config(on_box(5)).map(|config| config.mode),
            Some(ProjectMode::PerIdea)
        );
    }

    fn local(mailbox: &Mailbox) -> Vec<(String, OutgoingState)> {
        mailbox
            .local_in(THREAD)
            .into_iter()
            .map(|outgoing| {
                (
                    rho_agent_types::content_text(&outgoing.content),
                    outgoing.state.clone(),
                )
            })
            .collect()
    }

    /// The host's receipt comes before its log has the reply: the local
    /// copy stays until the log does, and only then does the next reply
    /// go, so the log holds them in the order written.
    #[test]
    fn a_reply_leaves_the_outbox_when_the_log_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        mailbox.set_draft(THREAD, "first".into());
        let delivery = mailbox
            .reply(THREAD, "first".into(), None)
            .expect("sent at once");
        assert_eq!(delivery.endpoint, ENDPOINT);
        assert_eq!(mailbox.draft(THREAD), "", "sending spends the draft");
        assert!(
            mailbox.reply(THREAD, "second".into(), None).is_none(),
            "one post per host at a time"
        );
        let after_receipt = mailbox.delivered(ENDPOINT, Ok(Answer::Done(MessageId(ChatSeq(4)))));
        assert!(after_receipt.is_none(), "the log has not caught up yet");
        assert_eq!(
            local(&mailbox),
            [
                ("first".to_owned(), OutgoingState::Queued),
                ("second".to_owned(), OutgoingState::Queued)
            ]
        );
        let next = mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(4, Some(2), Address::User, "first")],
        });
        assert!(next.is_some(), "the second goes once the first is logged");
        assert_eq!(
            local(&mailbox),
            [("second".to_owned(), OutgoingState::Queued)]
        );
    }

    /// A host that could not be reached is not a refusal: the reply stays
    /// queued and goes again when the host says hello.
    #[test]
    fn an_unreached_host_gets_the_reply_again_on_its_next_hello() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        mailbox
            .reply(THREAD, "hello?".into(), None)
            .expect("sent at once");
        let after = mailbox.delivered(ENDPOINT, Err(anyhow::anyhow!("not connected")));
        assert!(after.is_none(), "no retry until the host is back");
        assert_eq!(
            local(&mailbox),
            [("hello?".to_owned(), OutgoingState::Queued)]
        );
        let again = mailbox.heard(MailEvent::Hello {
            host: HOST,
            endpoint: ENDPOINT,
            head: ChatSeq(3),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert!(again.is_some(), "the hello sends it again");
    }

    /// A refusal is the host's answer: the reply stays readable, marked,
    /// and the next one goes.
    #[test]
    fn a_refused_reply_stays_marked_and_the_next_goes() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        mailbox
            .reply(THREAD, "no".into(), None)
            .expect("sent at once");
        mailbox.reply(THREAD, "yes".into(), None);
        let next = mailbox.delivered(
            ENDPOINT,
            Ok(Answer::Failed {
                reason: "thread is closed".into(),
            }),
        );
        assert!(next.is_some());
        assert_eq!(
            local(&mailbox),
            [
                (
                    "no".to_owned(),
                    OutgoingState::Refused {
                        reason: "thread is closed".into()
                    }
                ),
                ("yes".to_owned(), OutgoingState::Queued)
            ]
        );
    }

    /// What is unsent and what is drafted survive a restart: the copy
    /// holds them, and the next hello sends what waits.
    #[test]
    fn unsent_replies_and_drafts_outlive_the_window() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut mailbox = attached(dir.path());
            mailbox.reply(THREAD, "kept".into(), None);
            mailbox.set_draft(THREAD, "half written".into());
            mailbox.cache.flush();
        }
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        assert_eq!(mailbox.draft(THREAD), "half written");
        assert_eq!(
            local(&mailbox),
            [("kept".to_owned(), OutgoingState::Queued)]
        );
        assert_eq!(
            mailbox
                .chat(ENDPOINT)
                .and_then(|chat| chat.name(THREAD.message)),
            Some("a thread".to_owned()),
            "the log comes back from the copy"
        );
        mailbox.streams(HOST, "lab", &Link::detached());
        let sent = mailbox.heard(MailEvent::Hello {
            host: HOST,
            endpoint: ENDPOINT,
            head: ChatSeq(3),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert!(sent.is_some());
    }

    /// Detaching a host lets its mail go but keeps what the user wrote:
    /// the draft and the unsent reply.
    #[test]
    fn a_detached_host_takes_its_mail_and_leaves_the_users_words() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        mailbox.reply(THREAD, "kept".into(), None);
        mailbox.set_draft(THREAD, "half written".into());
        assert_eq!(mailbox.host_of(ENDPOINT), Some(HOST));
        assert_eq!(mailbox.detached(HOST), Some(ENDPOINT));
        assert!(mailbox.chat(ENDPOINT).is_none(), "its log is gone");
        assert_eq!(mailbox.host_of(ENDPOINT), None);
        assert_eq!(mailbox.draft(THREAD), "half written");
        assert_eq!(
            local(&mailbox),
            [("kept".to_owned(), OutgoingState::Queued)]
        );
        assert_eq!(mailbox.detached(HOST), None, "detached once");
    }

    /// A window draws before the logs are folded: the drafts are there
    /// at once, and the logs and the kept replies once they are read in,
    /// on another thread.
    #[test]
    fn the_logs_are_folded_off_the_window_and_read_in_after() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut mailbox = attached(dir.path());
            mailbox.reply(THREAD, "kept".into(), None);
            mailbox.set_draft(THREAD, "half written".into());
            mailbox.cache.flush();
        }
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, unread, _events) = Mailbox::start(db).unwrap();
        assert!(!mailbox.is_read());
        assert_eq!(mailbox.draft(THREAD), "half written");
        assert!(mailbox.chat(ENDPOINT).is_none(), "no log before it is read");
        assert!(local(&mailbox).is_empty());
        let logs = std::thread::spawn(move || unread.read()).join().unwrap();
        mailbox.read_in(logs);
        assert!(mailbox.is_read());
        assert_eq!(
            mailbox
                .chat(ENDPOINT)
                .and_then(|chat| chat.name(THREAD.message)),
            Some("a thread".to_owned())
        );
        assert_eq!(
            local(&mailbox),
            [("kept".to_owned(), OutgoingState::Queued)]
        );
    }

    /// An agent's ask in the thread is a claim; the user's reply, still
    /// in the outbox, settles it through what they had in view, and a
    /// reply that saw nothing settles nothing.
    #[test]
    fn a_queued_reply_settles_the_thread_it_answers() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let agent =
            rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(0)).unwrap();
        let clock = ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(4)),
        };
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![
                posted(4, Some(1), Address::User, "Flaky clock test"),
                record(
                    5,
                    ChatEvent::Joined {
                        thread: clock.message,
                        agent,
                    },
                ),
                posted(
                    6,
                    Some(4),
                    Address::Agent(agent),
                    "may I use a second clock?",
                ),
            ],
        });
        let now = jiff::Timestamp::from_second(10).unwrap();
        let marks = Marks::default();
        let claims = mailbox.claims(&marks, now);
        assert_eq!(claims.len(), 1, "{claims:?}");
        assert_eq!(claims[0].title, "Flaky clock test");
        assert_eq!(claims[0].context, "reef");
        let seen = claims[0].seen;

        mailbox.reply(clock, "without reading".into(), None);
        assert_eq!(mailbox.claims(&marks, now).len(), 1, "it saw nothing");
        mailbox.reply(clock, "yes".into(), Some(seen));
        assert_eq!(mailbox.claims(&marks, now), [], "the reply answers the ask");
    }
}

impl crate::work::Mail for Mailbox {
    fn chat(&self, host: EndpointId) -> Option<&HostChat> {
        Mailbox::chat(self, host)
    }

    fn project_address(&self, root: ThreadId) -> Option<String> {
        Mailbox::project_address(self, root)
    }
}
