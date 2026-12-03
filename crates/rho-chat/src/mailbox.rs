//! Mail for a window that is not the frame's: each attached host's log
//! folded into its forest, the disk copy it starts from, the user's
//! drafts, and replies delivered through the outbox. Nothing here draws or
//! runs: a delivery is handed back as a [`Delivery`] for the caller to
//! await on any executor, and its answer comes back through
//! [`Mailbox::delivered`].
//!
//! What the user writes goes through here: each thread's draft, the
//! unsent threads this device is writing ([`Unsent`]), and what is sent
//! from them, replies, starts and tangents, which wait in the outbox until
//! their host logs them. Label commands ask the host through
//! [`Mailbox::call`]. What the mail claims of the user's attention is
//! [`Mailbox::claims`]; what came of what the user sent, for the window
//! to say, is [`Mailbox::take_said`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::future::BoxFuture;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agent_types::{
    ChatSeq, ContentPart, Directives, EndpointId, LabelName, MessageId, RuntimeCatalogue, UnixMs,
};
use rho_dealer::facts::Seen;
use rho_dealer::{Addressed as _, Claim, Marks, MarksRevision, Moved, Snapshot};
use rho_rpc::protocol::Answer;

use crate::cache::{Cache, Writes};
use crate::draft::{Draft, DraftImage, Unsent, UnsentState};
use crate::fold::HostChat;
use crate::names::LabelNames;
use crate::outbox::{self, Outbox, Outgoing, OutgoingId, OutgoingState, Receipt};
use crate::protocol::{
    CreateLabel, Name, Post, RemoveLabel, RenameLabel, RetryStart, StartThread, TagThread,
};
use crate::stream::{Cursors, MailEvent, MailStream};
use crate::{LocalThreadId, ThreadId, UnsentId, cards};

/// One attached host: what the user calls it, how to reach it, and whose
/// log it carries: as its address says, until its session says.
struct Slot {
    name: String,
    link: Link,
    endpoint: Option<EndpointId>,
    /// How far its log went as its session said hello: the copy holds the
    /// whole log once it reads that far ([`Mailbox::caught_up`]).
    hello_head: Option<ChatSeq>,
}

pub struct Mailbox {
    cache: Cache,
    cursors: Cursors,
    logs: HashMap<EndpointId, HostChat>,
    hosts: HashMap<HostId, Slot>,
    outbox: Outbox,
    /// What the outbox kept on disk, until the logs it goes to are read
    /// in.
    kept_outbox: Option<Vec<(EndpointId, u64, Outgoing)>>,
    drafts: HashMap<ThreadId, Draft>,
    local_drafts: HashMap<LocalThreadId, Draft>,
    unsent: BTreeMap<UnsentId, Unsent>,
    /// The runtimes each host offered in its last hello, kept on disk, so
    /// `:model` knows them while the host is away.
    runtimes: HashMap<EndpointId, RuntimeCatalogue>,
    /// What came of what the user sent, until the window says it.
    said: Vec<Said>,
    events: UnboundedSender<MailEvent>,
    /// The claims [`Self::claims`] last gave, and what they were read
    /// from: a call makes again only the threads that moved since.
    claimed: RefCell<Claimed>,
    /// The label names two held hosts share, as [`Self::label_names`]
    /// last read them.
    names: RefCell<NamesRead>,
    /// Legacy host endpoints migrated live when a newly attached host matched
    /// an unattached pre-PQ host's first message.
    migrated_hosts: Vec<(EndpointId, EndpointId)>,
}

/// [`LabelNames`] and the head of each log they were read from: read
/// again only once a log moved, not for every name shown.
#[derive(Default)]
struct NamesRead {
    heads: Vec<(EndpointId, ChatSeq)>,
    names: Rc<LabelNames>,
}

/// The claims [`Mailbox::claims`] last gave, and what they were read from.
/// The first are made on the mail thread ([`Logs::claim`]), each claim
/// its own (`C` is [`Claim`]), and handed to the window, which shares them.
struct Claimed<C = Arc<Claim>> {
    hosts: HashMap<EndpointId, ClaimedHost<C>>,
    /// The label names more than one host uses, as the claims show them.
    names: LabelNames,
    /// How far the ledger was read.
    marks: Option<MarksRevision>,
}

impl<C> Default for Claimed<C> {
    fn default() -> Self {
        Self {
            hosts: HashMap::new(),
            names: LabelNames::default(),
            marks: None,
        }
    }
}

/// One host's claims, and what they were read from.
struct ClaimedHost<C> {
    /// What the user calls the host, as the claims' labels show it.
    alias: String,
    /// The log as far as it was read ([`HostChat::touched_since`]): a
    /// label put on, renamed or taken off touches every message under the
    /// threads that carry it.
    through: ChatSeq,
    /// How far replies not yet logged read each thread.
    replied: HashMap<MessageId, ChatSeq>,
    /// Each thread's claim, for the threads that have one.
    threads: BTreeMap<MessageId, C>,
}

impl<C> Default for ClaimedHost<C> {
    fn default() -> Self {
        Self {
            alias: String::new(),
            through: ChatSeq(0),
            replied: HashMap::new(),
            threads: BTreeMap::new(),
        }
    }
}

/// How [`Claimed`] holds a claim: its own on the mail thread, shared in
/// the window.
trait HeldClaim {
    fn held(claim: Claim) -> Self;
    fn claim(&self) -> &Claim;
}

impl HeldClaim for Claim {
    fn held(claim: Claim) -> Self {
        claim
    }

    fn claim(&self) -> &Claim {
        self
    }
}

impl HeldClaim for Arc<Claim> {
    fn held(claim: Claim) -> Self {
        Arc::new(claim)
    }

    fn claim(&self) -> &Claim {
        self
    }
}

impl Claimed<Claim> {
    /// Shared, for the window.
    fn shared(self) -> Claimed {
        Claimed {
            hosts: self
                .hosts
                .into_iter()
                .map(|(endpoint, host)| {
                    let threads = host
                        .threads
                        .into_iter()
                        .map(|(thread, claim)| (thread, Arc::new(claim)))
                        .collect();
                    let host = ClaimedHost {
                        alias: host.alias,
                        through: host.through,
                        replied: host.replied,
                        threads,
                    };
                    (endpoint, host)
                })
                .collect(),
            names: self.names,
            marks: self.marks,
        }
    }
}

impl<C: HeldClaim> Claimed<C> {
    /// Makes again the claims of every thread on `hosts` that moved since
    /// the last call: in its log, its marks as of `revision`, or how far
    /// `replied` says replies not yet logged read it. `hosts` are with
    /// what the user calls each, and `chats` their logs; once a label name
    /// is shared or no longer is, or a host is called otherwise, every
    /// claim takes its labels as `names` shows them now.
    fn claim(
        &mut self,
        hosts: &[(EndpointId, String)],
        chats: &HashMap<EndpointId, HostChat>,
        names: &LabelNames,
        marks: &Marks,
        revision: MarksRevision,
        replied: impl Fn(EndpointId, &HostChat) -> HashMap<MessageId, ChatSeq>,
    ) {
        let renamed = self.names != *names;
        if renamed {
            self.names = names.clone();
        }
        // The threads whose marks moved, by host.
        let moved = self.marks.map(|revision| marks.moved_since(revision));
        let mut moved = match moved {
            Some(Moved::Nodes(nodes)) => {
                let mut by_host: HashMap<EndpointId, Vec<MessageId>> = HashMap::new();
                for thread in nodes.into_iter().filter_map(ThreadId::from_address) {
                    by_host.entry(thread.host).or_default().push(thread.message);
                }
                by_host
            }
            // Marks never read, or another ledger: every thread is made
            // again.
            Some(Moved::Everything) | None => {
                self.hosts.clear();
                HashMap::new()
            }
        };
        self.marks = Some(revision);
        self.hosts
            .retain(|endpoint, _| hosts.iter().any(|(held, _)| held == endpoint));
        for (endpoint, alias) in hosts {
            let Some(chat) = chats.get(endpoint) else {
                continue;
            };
            let kept = self.hosts.entry(*endpoint).or_default();
            // A log read again from the start: every thread is made again.
            if chat.head < kept.through {
                *kept = ClaimedHost::default();
            }
            let renamed = renamed || kept.alias != *alias;
            if kept.alias != *alias {
                kept.alias.clone_from(alias);
            }
            let host = cards::Host {
                endpoint: *endpoint,
                chat,
                name: alias,
                names,
            };
            // Each thread that may have moved; one named twice is made twice.
            // Read from the start, that is every thread.
            let mut dirty: Vec<MessageId> = match kept.through {
                ChatSeq(0) => cards::heads(chat).into_iter().collect(),
                through => chat.touched_since(through).collect(),
            };
            dirty.extend(moved.remove(endpoint).into_iter().flatten());
            let replied = replied(*endpoint, chat);
            dirty.extend(
                replied
                    .iter()
                    .filter(|(thread, through)| kept.replied.get(thread) != Some(through))
                    .chain(
                        kept.replied
                            .iter()
                            .filter(|(thread, _)| !replied.contains_key(thread)),
                    )
                    .map(|(thread, _)| *thread),
            );
            kept.replied = replied;
            // Only how the labels read moved: each claim takes them again.
            if renamed {
                for (thread, held) in &mut kept.threads {
                    let labels = cards::labels(&host, *thread);
                    if held.claim().labels != labels {
                        let mut claim = held.claim().clone();
                        claim.labels = labels;
                        *held = C::held(claim);
                    }
                }
            }
            let replied = &kept.replied;
            let claim = |thread: MessageId| {
                if !cards::is_head(chat, thread) {
                    return None;
                }
                let address = ThreadId {
                    host: *endpoint,
                    message: thread,
                }
                .address();
                let facts = marks.get(&address).facts();
                let replied = replied.get(&thread).copied();
                let mut claim = cards::thread_claim(chat, thread, address, facts, replied)?;
                claim.labels = cards::labels(&host, thread);
                Some(claim)
            };
            // Every thread, on the first call: on a long history, more
            // than a frame's worth.
            let made = crate::fold::on_cores(&dirty, CLAIMS_RUN, |threads| {
                let made: Vec<_> = threads.iter().map(|&thread| claim(thread)).collect();
                made
            });
            for (thread, claim) in dirty.into_iter().zip(made.into_iter().flatten()) {
                match claim {
                    Some(claim) => kept.threads.insert(thread, C::held(claim)),
                    None => kept.threads.remove(&thread),
                };
            }
            kept.through = chat.head;
        }
    }
}

/// What came of something the user sent, for the window to say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// The host took an unsent thread and its log holds it: it is
    /// `thread` now, a fresh thread's root or the message a tangent hangs
    /// under, and the unsent thread is gone.
    Started {
        unsent: UnsentId,
        thread: ThreadId,
        text: String,
    },
    /// The host would not take it. An unsent thread is being written
    /// again, its words as they were; a reply stays in the outbox,
    /// marked, and is not sent again.
    Refused { what: Sent, reason: String },
}

/// What a reply was written in: the thread's draft, one of its replies
/// the host refused, written again in place (`chat.flow Answer a
/// message`), or the thread's opening words, written again in place to
/// retry a start that failed, which stay as they were in the log: the
/// retry carries the words as they now read, and no image; or a command that
/// says the words itself, leaving the draft as it is (`resume interrupted
/// threads`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Written {
    Draft,
    Refused(OutgoingId),
    Opening,
    Command,
}

/// What the user sent that a host refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    Unsent(UnsentId),
    /// A reply, or a retry of a failed start, in this thread.
    Reply(ThreadId),
}

/// The threads a core makes claims for at the least: a thread is not
/// worth starting for fewer, a few microseconds each.
const CLAIMS_RUN: usize = 256;

/// The mail on disk, not yet read, and what the sessions say meanwhile.
pub struct Unread {
    db: rho_db::RhoDb,
    /// Each host, and how far the copy read its log.
    hosts: Vec<(EndpointId, ChatSeq)>,
    cursors: Cursors,
    incoming: UnboundedReceiver<MailEvent>,
}

/// Every host's mail, read, with what the sessions sent while it was.
pub struct Logs {
    chats: HashMap<EndpointId, HostChat>,
    /// What the folds wrote, for the copy.
    writes: Writes,
    /// What the sessions said besides their records, in order, for the
    /// mailbox to hear.
    heard: Vec<MailEvent>,
    incoming: UnboundedReceiver<MailEvent>,
    /// The claims [`Self::claim`] made, if it did.
    claimed: Claimed<Claim>,
}

impl Logs {
    /// Makes the claims of every thread with `marks`, so the window's
    /// first [`Mailbox::claims`] makes again only what moved since: on a
    /// long history, making them all takes more than a frame. Each host
    /// is called by its identity here; what the user calls it changes
    /// only how the labels read.
    pub fn claim(&mut self, marks: &Snapshot) {
        let hosts: Vec<(EndpointId, String)> = self
            .chats
            .keys()
            .map(|endpoint| (*endpoint, endpoint.to_string()))
            .collect();
        let names = LabelNames::new(self.chats.iter().map(|(endpoint, chat)| (*endpoint, chat)));
        self.claimed.claim(
            &hosts,
            &self.chats,
            &names,
            marks.marks(),
            marks.revision(),
            // The outbox is read in with the logs, in the window.
            |_, _| HashMap::new(),
        );
    }
}

impl Unread {
    /// Reads every host's mail: the slow part of opening, for any thread.
    /// A host's catch-up arrives meanwhile, page after page, and waits for
    /// it; it is folded here too, so the window starts with the mail as
    /// the host has it and folds none of that backlog itself.
    pub fn read(mut self) -> Logs {
        let mut chats: HashMap<EndpointId, HostChat> = self
            .hosts
            .into_iter()
            .map(|(endpoint, head)| (endpoint, crate::cache::read_mail(&self.db, endpoint, head)))
            .collect();
        let mut writes = Writes::default();
        let mut heard = Vec::new();
        // Whose log each session carries: its hello comes first.
        let mut endpoints = HashMap::new();
        while let Ok(event) = self.incoming.try_recv() {
            match event {
                MailEvent::Hello {
                    host,
                    endpoint,
                    head,
                    fresh,
                    runtimes,
                } => {
                    endpoints.insert(host, endpoint);
                    if fresh {
                        writes.reset(endpoint);
                        chats.insert(endpoint, HostChat::default());
                    }
                    // The copy it did not hold is dropped already.
                    heard.push(MailEvent::Hello {
                        host,
                        endpoint,
                        head,
                        fresh: false,
                        runtimes,
                    });
                }
                MailEvent::Records { host, records } => match endpoints.get(&host) {
                    // Nothing is sent before the mailbox hears the hello, so
                    // no reply waits on these records.
                    Some(&endpoint) => {
                        writes.fold(endpoint, chats.entry(endpoint).or_default(), &records);
                        if let Some(last) = records.last() {
                            self.cursors.advance(endpoint, last.seq);
                        }
                    }
                    None => heard.push(MailEvent::Records { host, records }),
                },
                event => heard.push(event),
            }
        }
        Logs {
            chats,
            writes,
            heard,
            incoming: self.incoming,
            claimed: Claimed::default(),
        }
    }
}

/// A post on its way to `endpoint`. Await `answer` and hand it to
/// [`Mailbox::delivered`]: what the host logged, or why it refused, or an
/// error when it could not be reached.
pub struct Delivery {
    pub endpoint: EndpointId,
    pub answer: BoxFuture<'static, anyhow::Result<Result<Receipt, String>>>,
}

/// What follows a host's answer to a delivery ([`Mailbox::delivered`]).
pub enum Then {
    /// The post the answer freed to go.
    Deliver(Delivery),
    /// The host was not reached, though its session may be up and say no
    /// hello again: after [`RETRY_AFTER`], [`Mailbox::redeliver`] sends
    /// its post again, unless a hello sent it first.
    Retry(EndpointId),
    /// Nothing goes until the host's log or session moves.
    Wait,
}

/// How long a post its host was not reached with waits to go again.
pub const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

impl From<Option<Delivery>> for Then {
    fn from(delivery: Option<Delivery>) -> Self {
        delivery.map_or(Self::Wait, Self::Deliver)
    }
}

impl Mailbox {
    /// The mail as the copy in `db` holds it, and the receiver every
    /// host's session reports to: each of its events goes to
    /// [`Self::heard`].
    pub fn open(db: rho_db::RhoDb) -> std::io::Result<(Self, UnboundedReceiver<MailEvent>)> {
        let (mut mailbox, unread) = Self::start(db)?;
        // No host is attached yet, so no session said anything.
        let (incoming, _) = mailbox.read_in(unread.read());
        Ok((mailbox, incoming))
    }

    /// [`Self::open`] in two steps, for a window that must draw before
    /// the logs are folded, which takes seconds on a long history. The
    /// mailbox starts with the cursors, drafts and outbox, so hosts can
    /// attach with their streams at once; [`Unread::read`] folds the logs
    /// and what the sessions sent meanwhile on any thread, and
    /// [`Self::read_in`] hands them in. Until then it holds no thread.
    pub fn start(db: rho_db::RhoDb) -> std::io::Result<(Self, Unread)> {
        let cache = Cache::open_on(db.clone())?;
        let loaded = cache.load();
        let cursors = Cursors::new(loaded.cursors.clone());
        let (events, incoming) = unbounded();
        let unread = Unread {
            db,
            hosts: loaded.cursors,
            cursors: cursors.clone(),
            incoming,
        };
        let mailbox = Self {
            cache,
            cursors,
            logs: HashMap::new(),
            hosts: HashMap::new(),
            outbox: Outbox::load(Vec::new()),
            kept_outbox: Some(loaded.outbox),
            drafts: loaded.drafts.into_iter().collect(),
            local_drafts: loaded.local_drafts.into_iter().collect(),
            unsent: loaded.unsent.into_iter().collect(),
            runtimes: loaded.runtimes.into_iter().collect(),
            said: Vec::new(),
            events,
            claimed: RefCell::default(),
            names: RefCell::default(),
            migrated_hosts: Vec::new(),
        };
        Ok((mailbox, unread))
    }

    /// Takes the logs [`Unread::read`] folded, with the claims made of
    /// them if [`Logs::claim`] made any, and what the outbox kept; then hears
    /// what else the sessions said meanwhile. Gives back the
    /// receiver every session reports to from now on, for
    /// [`Self::heard`], and the posts to deliver.
    pub fn read_in(
        &mut self,
        Logs {
            chats,
            writes,
            heard,
            incoming,
            claimed,
        }: Logs,
    ) -> (UnboundedReceiver<MailEvent>, Vec<Delivery>) {
        let Some(kept) = self.kept_outbox.take() else {
            unreachable!("the logs are read in once: they come from the one `Unread`");
        };
        self.cache.write(writes);
        self.logs = chats;
        *self.claimed.get_mut() = claimed.shared();
        self.outbox = Outbox::load(kept);
        let deliveries = heard
            .into_iter()
            .filter_map(|event| self.heard(event))
            .collect();
        (incoming, deliveries)
    }

    /// Whether the logs are in ([`Self::read_in`]).
    pub fn is_read(&self) -> bool {
        self.kept_outbox.is_none()
    }

    /// The streams a newly attached host carries: its mail session.
    /// `endpoint` is whose log it carries, when its address says before
    /// it answers, so the log of a host that is away is still called by
    /// the name it is attached under.
    pub fn streams(
        &mut self,
        host: HostId,
        name: &str,
        endpoint: Option<EndpointId>,
        link: &Link,
    ) -> Vec<Arc<dyn HostStream>> {
        self.hosts.insert(
            host,
            Slot {
                name: name.to_owned(),
                link: link.clone(),
                endpoint,
                hello_head: None,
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
                head,
                fresh,
                runtimes,
            } => {
                if let Some(slot) = self.hosts.get_mut(&host) {
                    slot.endpoint = Some(endpoint);
                    slot.hello_head = Some(head);
                }
                if self.runtimes.get(&endpoint) != Some(&runtimes) {
                    self.cache.write_runtimes(endpoint, runtimes.clone());
                    self.runtimes.insert(endpoint, runtimes);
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
                self.cache.fold(endpoint, chat, &records);
                if let Some(last) = records.last() {
                    self.cursors.advance(endpoint, last.seq);
                }
                let migrated = self.maybe_migrate_legacy_host(endpoint);
                self.finish_posted(endpoint)
                    .or_else(|| migrated.then(|| self.next_delivery(endpoint)).flatten())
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

    /// Any pre-PQ -> ML-DSA-65 host endpoint migrations discovered live while
    /// folding records, for the window to reload its ledger marks.
    pub fn take_migrated_hosts(&mut self) -> Vec<(EndpointId, EndpointId)> {
        std::mem::take(&mut self.migrated_hosts)
    }

    fn maybe_migrate_legacy_host(&mut self, endpoint: EndpointId) -> bool {
        if self.logs.len() <= 1 {
            return false;
        }
        let Some(first) = self.logs.get(&endpoint).and_then(|chat| chat.messages().next()) else {
            return false;
        };
        let matching: Vec<EndpointId> = self
            .logs
            .iter()
            .filter_map(|(&other, chat)| {
                if other == endpoint || self.host_of(other).is_some() {
                    return None;
                }
                let other_first = chat.messages().next()?;
                crate::cache::same_first_message(other_first, first).then_some(other)
            })
            .collect();
        if matching.is_empty() {
            return false;
        }
        for old in matching {
            self.logs.remove(&old);
            self.cursors.reset(old);
            self.runtimes.remove(&old);
            self.outbox.migrate_host(old, endpoint);
            let moved_drafts: Vec<(ThreadId, Draft)> = self
                .drafts
                .keys()
                .filter(|thread| thread.host == old)
                .copied()
                .collect::<Vec<_>>()
                .into_iter()
                .filter_map(|thread| Some((thread, self.drafts.remove(&thread)?)))
                .collect();
            for (thread, draft) in moved_drafts {
                self.drafts
                    .entry(ThreadId {
                        host: endpoint,
                        message: thread.message,
                    })
                    .or_insert(draft);
            }
            for unsent in self.unsent.values_mut() {
                if let Some(origin) = &mut unsent.origin
                    && origin.host == old
                {
                    origin.host = endpoint;
                }
                if let Some(under) = &mut unsent.under
                    && under.host == old
                {
                    under.host = endpoint;
                }
                if unsent.state == UnsentState::Sending(old) {
                    unsent.state = UnsentState::Sending(endpoint);
                }
            }
            rho_dealer::address::register_host_alias(&old.to_string(), &endpoint.to_string());
            self.cache.migrate_host(old, endpoint);
            self.migrated_hosts.push((old, endpoint));
        }
        true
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

    /// What the status bar says, quietly, of the threads stuck on a model,
    /// one notice for each host and provider: `lab · gpt stuck · 3`. No
    /// thread deals for it; a trouble that will not mend by itself is one
    /// card ([`cards::outside_claims`]).
    pub fn stuck(&self) -> Vec<String> {
        self.hosts()
            .into_iter()
            .filter_map(|(endpoint, name)| Some((self.chat(endpoint)?, name)))
            .flat_map(|(chat, name)| {
                chat.stuck()
                    .into_iter()
                    .map(move |(provider, threads)| {
                        format!("{name} · {provider} stuck · {threads}")
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Each attached host with an agent that waits on an empty Claude
    /// allowance, with the account it waits on: what `switch claude
    /// account` switches when no host is named.
    pub fn empty_allowances(&self) -> Vec<(HostId, String)> {
        let mut empty = Vec::new();
        for (endpoint, chat) in &self.logs {
            let Some(host) = self.host_of(*endpoint) else {
                continue;
            };
            for (_, work) in chat.works() {
                if let rho_agent_types::ThreadWork::AllowanceEmpty { account, .. } = work
                    && !empty.contains(&(host, account.clone()))
                {
                    empty.push((host, account));
                }
            }
        }
        empty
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

    /// The runtimes the host with that identity offers, as it said in its
    /// last hello, on this device ever: before it says hello again, and
    /// while it is away, too.
    pub fn runtime_catalogue(&self, endpoint: EndpointId) -> Option<&RuntimeCatalogue> {
        self.runtimes.get(&endpoint)
    }

    pub fn chat(&self, endpoint: EndpointId) -> Option<&HostChat> {
        self.logs.get(&endpoint)
    }

    /// Whether the copy holds `endpoint`'s whole log as its host last said
    /// it: its session said hello, and the copy read as far as the head it
    /// said then. Until then a thread not in the copy may still come.
    pub fn caught_up(&self, endpoint: EndpointId) -> bool {
        let Some(head) = self
            .hosts
            .values()
            .find(|slot| slot.endpoint == Some(endpoint))
            .and_then(|slot| slot.hello_head)
        else {
            return false;
        };
        self.chat(endpoint).is_some_and(|chat| chat.head >= head)
    }

    /// Whether the copy holds any host's mail: false only on a first
    /// start, before any host's log has come in.
    pub fn holds_mail(&self) -> bool {
        self.logs.values().any(|chat| chat.head > ChatSeq::ZERO)
    }

    /// The attached hosts the copy holds nothing of yet, as on a first
    /// start, whose logs have not caught up since ([`Self::caught_up`]):
    /// what waits on them is not known until they answer.
    pub fn unknown_hosts(&self) -> Vec<HostId> {
        self.hosts
            .iter()
            .filter(|(_, slot)| {
                let held = slot
                    .endpoint
                    .and_then(|endpoint| self.logs.get(&endpoint))
                    .is_some_and(|chat| chat.head > ChatSeq::ZERO);
                !held
                    && !slot
                        .endpoint
                        .is_some_and(|endpoint| self.caught_up(endpoint))
            })
            .map(|(host, _)| *host)
            .collect()
    }

    /// Which label names two held hosts share, as their logs say now.
    pub fn label_names(&self) -> Rc<LabelNames> {
        let mut read = self.names.borrow_mut();
        let current = read.heads.len() == self.logs.len()
            && read.heads.iter().all(|(endpoint, head)| {
                self.logs
                    .get(endpoint)
                    .is_some_and(|chat| chat.head == *head)
            });
        if !current {
            *read = NamesRead {
                heads: self
                    .logs
                    .iter()
                    .map(|(endpoint, chat)| (*endpoint, chat.head))
                    .collect(),
                names: Rc::new(LabelNames::new(
                    self.logs.iter().map(|(endpoint, chat)| (*endpoint, chat)),
                )),
            };
        }
        Rc::clone(&read.names)
    }

    /// A host's label as the window shows it: `rho`, or `rho@lab` while
    /// another held host has a `rho` too.
    pub fn label_shown(&self, host: EndpointId, label: &LabelName) -> String {
        self.label_names().display(&self.host_name(host), label)
    }

    /// Every label of every held host as the window shows it, in its
    /// order.
    pub fn labels(&self) -> Vec<(EndpointId, LabelName, String)> {
        let names = self.label_names();
        let mut labels: Vec<_> = self
            .hosts()
            .into_iter()
            .filter_map(|(host, alias)| Some((host, alias, self.chat(host)?)))
            .flat_map(|(host, alias, chat)| {
                let names = &names;
                chat.labels()
                    .map(move |(label, _)| (host, label.clone(), names.display(&alias, label)))
            })
            .collect();
        labels.sort_by(|a, b| a.2.cmp(&b.2));
        labels
    }

    /// The labels `thread` carries, as the window shows them.
    pub fn labels_shown(&self, thread: ThreadId) -> Vec<String> {
        let Some(chat) = self.chat(thread.host) else {
            return Vec::new();
        };
        let (names, name) = (self.label_names(), self.host_name(thread.host));
        cards::labels(
            &cards::Host {
                endpoint: thread.host,
                chat,
                name: &name,
                names: &names,
            },
            thread.message,
        )
    }

    /// The labels a typed name means (`rho`, `:rho`, `rho@lab`), on the
    /// held hosts ([`LabelNames::resolve`]).
    pub fn resolve_label(&self, typed: &str) -> Vec<(EndpointId, LabelName)> {
        self.label_names().resolve(typed, &self.hosts())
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

    /// What the user is writing in `thread`.
    pub fn draft(&self, thread: ThreadId) -> &Draft {
        self.drafts.get(&thread).unwrap_or(&NO_DRAFT)
    }

    /// Every thread's draft that holds words.
    pub fn drafts(&self) -> impl Iterator<Item = (ThreadId, &Draft)> {
        self.drafts.iter().map(|(thread, draft)| (*thread, draft))
    }

    pub fn set_draft(&mut self, thread: ThreadId, draft: Draft) {
        let draft = draft.kept_after(self.draft(thread));
        self.cache.write_draft(&thread.address(), draft.clone());
        if draft.is_empty() {
            self.drafts.remove(&thread);
        } else {
            self.drafts.insert(thread, draft);
        }
    }

    /// What the user is writing in a `🔒` local thread, which no host is
    /// sent.
    pub fn local_draft(&self, thread: LocalThreadId) -> &Draft {
        self.local_drafts.get(&thread).unwrap_or(&NO_DRAFT)
    }

    /// Every `🔒` thread's draft that holds words.
    pub fn local_drafts(&self) -> impl Iterator<Item = (LocalThreadId, &Draft)> {
        self.local_drafts
            .iter()
            .map(|(thread, draft)| (*thread, draft))
    }

    pub fn set_local_draft(&mut self, thread: LocalThreadId, mut draft: Draft) {
        draft = draft.kept_after(self.local_draft(thread));
        if *self.local_draft(thread) == draft {
            return;
        }
        self.cache.write_local_draft(thread, draft.clone());
        if draft.is_empty() {
            self.local_drafts.remove(&thread);
        } else {
            self.local_drafts.insert(thread, draft);
        }
    }

    /// Opens an unsent thread, being written; onto disk with it.
    pub fn new_unsent(&mut self, mut unsent: Unsent) -> UnsentId {
        unsent.state = UnsentState::Writing;
        let id = UnsentId(rand::random());
        self.cache.write_unsent(id, Some(unsent.clone()));
        self.unsent.insert(id, unsent);
        id
    }

    pub fn unsent(&self, id: UnsentId) -> Option<&Unsent> {
        self.unsent.get(&id)
    }

    /// Every unsent thread on this device, being written or sent.
    pub fn unsents(&self) -> impl Iterator<Item = (UnsentId, &Unsent)> {
        self.unsent.iter().map(|(id, unsent)| (*id, unsent))
    }

    /// What an unsent thread's Draft holds ([`Unsent::writing`]): its
    /// words while they are written; once sent, they stay as sent until
    /// its host has them, and this is what is written after them.
    pub fn set_unsent_draft(&mut self, id: UnsentId, draft: Draft) {
        let Some(unsent) = self.unsent.get_mut(&id) else {
            return;
        };
        let draft = draft.kept_after(unsent.writing());
        if *unsent.writing() == draft {
            return;
        }
        match unsent.state {
            UnsentState::Writing => unsent.draft = draft,
            UnsentState::Sending(_) | UnsentState::Refused(_) => unsent.reply = draft,
        }
        self.cache.write_unsent(id, Some(unsent.clone()));
    }

    /// Lets an unsent thread go, as closing an empty one does or `discard
    /// thread`: one being written or refused, or one sent that waits for
    /// its host. Whether it was there to let go; one on its way is not, as
    /// its host may have it already.
    pub fn discard_unsent(&mut self, id: UnsentId) -> bool {
        if self.withdraw_unsent(id).is_err() {
            return false;
        }
        self.unsent.remove(&id);
        self.cache.write_unsent(id, None);
        true
    }

    /// Takes a sent unsent thread's words back from the outbox while they
    /// wait there; `Err` with its host once they are on their way, and
    /// with none for no such thread.
    fn withdraw_unsent(&mut self, id: UnsentId) -> Result<(), Option<EndpointId>> {
        match self.unsent.get(&id).map(|unsent| &unsent.state) {
            Some(UnsentState::Writing | UnsentState::Refused(_)) => Ok(()),
            Some(UnsentState::Sending(host)) => {
                let host = *host;
                let (host, kept) = self.outbox.withdraw_queued(id.0).ok_or(Some(host))?;
                self.cache.write_outbox(host, kept);
                Ok(())
            }
            None => Err(None),
        }
    }

    /// The opening words of a sent unsent thread, still queued or refused,
    /// written again in place as `words`: what waited in the outbox is
    /// taken back, and the thread is being written again with them, what
    /// was written after them still its draft's, for [`Self::start_thread`]
    /// or [`Self::send_tangent`] to send them as they now read, maybe to
    /// another host. `Err` with its host once they are on their way, as
    /// the host may have them already; nothing changes then.
    pub fn write_opening_again(
        &mut self,
        id: UnsentId,
        words: Draft,
    ) -> Result<(), Option<EndpointId>> {
        if self.unsent.get(&id).map(|unsent| &unsent.state) == Some(&UnsentState::Writing) {
            return Err(None);
        }
        self.withdraw_unsent(id)?;
        let unsent = self.unsent.get_mut(&id).expect("withdrawn above");
        unsent.state = UnsentState::Writing;
        unsent.draft = words;
        self.cache.write_unsent(id, Some(unsent.clone()));
        Ok(())
    }

    /// Sends a fresh unsent thread to `host` as a start: `labels` and
    /// `directives` are what its words named, as `host` calls them, and
    /// `text` the words beside them. It goes in the outbox under the
    /// thread's own id, and it waits as sent until the host's log holds
    /// the thread ([`Said::Started`]). Nothing goes for a thread not being
    /// written, or a tangent ([`Self::send_tangent`]).
    pub fn start_thread(
        &mut self,
        id: UnsentId,
        host: EndpointId,
        labels: Vec<LabelName>,
        directives: Directives,
        text: String,
    ) -> Option<Delivery> {
        let unsent = self.unsent.get(&id)?;
        if unsent.state != UnsentState::Writing || unsent.under.is_some() {
            return None;
        }
        let content = unsent.draft.content(text);
        self.send_unsent(
            id,
            host,
            Outgoing {
                at: UnixMs::now(),
                labels,
                content,
                delivery: outbox::Delivery::Start { directives },
                state: OutgoingState::Queued,
            },
        )
    }

    /// Sends a forked tangent to the host of the message it hangs under,
    /// as its first words there; it waits as sent until that host's log
    /// holds them ([`Said::Started`]).
    pub fn send_tangent(
        &mut self,
        id: UnsentId,
        labels: Vec<LabelName>,
        text: String,
    ) -> Option<Delivery> {
        let unsent = self.unsent.get(&id)?;
        if unsent.state != UnsentState::Writing {
            return None;
        }
        let under = unsent.under?;
        let content = unsent.draft.content(text);
        self.send_unsent(
            id,
            under.host,
            Outgoing {
                at: UnixMs::now(),
                labels,
                content,
                delivery: outbox::Delivery::Mail {
                    parent: under.message,
                    settles: None,
                },
                state: OutgoingState::Queued,
            },
        )
    }

    fn send_unsent(
        &mut self,
        id: UnsentId,
        host: EndpointId,
        outgoing: Outgoing,
    ) -> Option<Delivery> {
        let unsent = self.unsent.get_mut(&id)?;
        unsent.state = UnsentState::Sending(host);
        self.cache.write_unsent(id, Some(unsent.clone()));
        let (_, kept) = self.outbox.keep(host, id.0, outgoing);
        self.cache.write_outbox(host, kept);
        self.next_delivery(host)
    }

    /// The newest reply in `thread` its host refused, which waits, marked
    /// `not sent`, to be written again in place.
    pub fn refused_reply(&self, thread: ThreadId) -> Option<OutgoingId> {
        (self.outbox.refused_reply(thread.host, thread.message)).map(OutgoingId)
    }

    /// The words and images of `refused`, a reply in `thread` its host
    /// refused, as written: what writing it again in place starts from.
    pub fn refused(&self, thread: ThreadId, refused: OutgoingId) -> Option<Draft> {
        let (host, outgoing) = self.outbox.get(refused.0)?;
        let mine = host == thread.host
            && outgoing.parent() == Some(thread.message)
            && matches!(outgoing.state, OutgoingState::Refused { .. });
        if !mine {
            return None;
        }
        let images = (outgoing.content.iter())
            .filter_map(|part| match part {
                ContentPart::Image {
                    media_type, data, ..
                } => Some(DraftImage::new(media_type.clone(), data.as_slice().into())),
                ContentPart::Text { .. } => None,
            })
            .collect();
        Some(Draft {
            text: rho_agent_types::content_text(&outgoing.content),
            pasted: Vec::new(),
            images,
            changed: outgoing.at,
        })
    }

    /// `refused`, written again and sent empty, leaves the thread: it
    /// goes from the outbox, never sent. Whether it was there.
    pub fn drop_refused(&mut self, thread: ThreadId, refused: OutgoingId) -> bool {
        if self.refused(thread, refused).is_none() {
            return false;
        }
        let Some((endpoint, kept)) = self.outbox.withdraw_refused(refused.0) else {
            return false;
        };
        self.cache.write_outbox(endpoint, kept);
        true
    }

    /// What the user wrote in `thread` that its host has not logged yet,
    /// oldest first.
    pub fn local_in(&self, thread: ThreadId) -> Vec<(OutgoingId, &Outgoing)> {
        self.outbox.local_under(thread.host, Some(thread.message))
    }

    /// Every thread on every host that wants the user, as a claim each
    /// (`cards::claims`), and each cause from outside their work, such as
    /// an empty Claude allowance, that holds agents up
    /// (`cards::outside_claims`). A reply still in the outbox settles its
    /// thread as a logged one does. A thread whose mail, marks and replies
    /// did not move since the last call, and whose labels read the same,
    /// gives the same claim, so a call makes and the desk weighs only what
    /// moved.
    pub fn claims(&self, marks: &Marks) -> Vec<Arc<Claim>> {
        let hosts = self.hosts();
        let names = self.label_names();
        let mut claimed = self.claimed.borrow_mut();
        claimed.claim(
            &hosts,
            &self.logs,
            &names,
            marks,
            marks.revision(),
            |endpoint, chat| cards::local_replied(chat, self.outbox.settlements(endpoint)),
        );
        let mut claims: Vec<Arc<Claim>> = hosts
            .iter()
            .filter_map(|(endpoint, _)| claimed.hosts.get(endpoint))
            .flat_map(|kept| kept.threads.values().cloned())
            .collect();
        claims.extend(
            cards::outside_claims(hosts.iter().filter_map(|(endpoint, name)| {
                Some((*endpoint, self.chat(*endpoint)?, name.as_str()))
            }))
            .into_iter()
            .map(Arc::new),
        );
        claims
    }

    /// Writes `text` in `thread`, with the images of what it was written
    /// in, `written`: it goes in the outbox, onto disk, and to the host as
    /// soon as nothing else of the host's is on its way. What it was
    /// written in is spent: the thread's draft, or a refused reply written
    /// again in place, which leaves the thread as its words go again. `labels`
    /// are what its words named, which the thread carries from then on.
    /// `seen` is how far the user had read the thread when they wrote, as a
    /// card says it: the reply settles every ping in view (`deal.a reply
    /// settles the card`).
    pub fn reply(
        &mut self,
        thread: ThreadId,
        labels: Vec<LabelName>,
        text: String,
        seen: Option<Seen>,
        written: Written,
    ) -> Option<Delivery> {
        let settles =
            seen.and_then(|seen| cards::answered(self.chat(thread.host)?, thread.message, seen));
        self.send_reply(
            thread,
            labels,
            text,
            written,
            outbox::Delivery::Mail {
                parent: thread.message,
                settles,
            },
        )
    }

    /// The `failed` stop a start in `thread` left that no agent took up
    /// since ([`HostChat::failed_start`]): the thread's opening words,
    /// written again in place, start it again ([`Self::retry_start`]). A retry
    /// of it on its way answers it as a logged one does: a reply after it
    /// is a reply.
    pub fn failed_start(&self, thread: ThreadId) -> Option<MessageId> {
        let stop = self.chat(thread.host)?.failed_start(thread.message)?;
        let retrying = self
            .outbox
            .local_under(thread.host, Some(thread.message))
            .into_iter()
            .any(|(_, outgoing)| {
                outgoing.state == outbox::OutgoingState::Queued
                    && matches!(
                        outgoing.delivery,
                        outbox::Delivery::Retry { failed_start, .. } if failed_start == stop
                    )
            });
        (!retrying).then_some(stop)
    }

    /// Answers `thread`'s `failed_start` with the opening words written
    /// again, `text`, which starts it again with `directives` over what
    /// the start was given; as [`Self::reply`] otherwise.
    pub fn retry_start(
        &mut self,
        thread: ThreadId,
        failed_start: MessageId,
        labels: Vec<LabelName>,
        directives: Directives,
        text: String,
        written: Written,
    ) -> Option<Delivery> {
        self.send_reply(
            thread,
            labels,
            text,
            written,
            outbox::Delivery::Retry {
                thread: thread.message,
                failed_start,
                directives,
            },
        )
    }

    fn send_reply(
        &mut self,
        thread: ThreadId,
        labels: Vec<LabelName>,
        text: String,
        written: Written,
        delivery: outbox::Delivery,
    ) -> Option<Delivery> {
        let content = match written {
            Written::Draft => {
                let content = self.draft(thread).content(text);
                self.set_draft(thread, Draft::default());
                content
            }
            Written::Refused(refused) => {
                let content = self.refused(thread, refused)?.content(text);
                self.drop_refused(thread, refused);
                content
            }
            Written::Opening => Draft::default().content(text),
            Written::Command => vec![ContentPart::Text { text }],
        };
        let (_, kept) = self.outbox.keep(
            thread.host,
            rand::random(),
            Outgoing {
                at: UnixMs::now(),
                labels,
                content,
                delivery,
                state: OutgoingState::Queued,
            },
        );
        self.cache.write_outbox(thread.host, kept);
        self.next_delivery(thread.host)
    }

    /// Puts `labels` on `thread`, whole, as its host calls them; `None`
    /// while no attached host carries its log.
    pub fn tag_thread(
        &self,
        thread: ThreadId,
        labels: Vec<LabelName>,
    ) -> Option<impl Future<Output = anyhow::Result<()>> + Send + 'static> {
        self.call(
            thread.host,
            TagThread {
                thread: thread.message,
                labels,
            },
        )
    }

    /// Renames one of `host`'s labels on every thread that carries it.
    pub fn rename_label(
        &self,
        host: EndpointId,
        from: LabelName,
        to: LabelName,
    ) -> Option<impl Future<Output = anyhow::Result<()>> + Send + 'static> {
        self.call(host, RenameLabel { from, to })
    }

    /// Makes a label on `host`: a plain tag, or one that binds a workspace
    /// or a swarm.
    pub fn create_label(
        &self,
        host: EndpointId,
        name: LabelName,
        binding: rho_agent_types::LabelBinding,
    ) -> Option<impl Future<Output = anyhow::Result<()>> + Send + 'static> {
        self.call(host, CreateLabel { name, binding })
    }

    /// Names `thread`, a host's thread's first message; an empty name
    /// takes the name back.
    pub fn name_thread(
        &self,
        thread: ThreadId,
        name: String,
    ) -> Option<impl Future<Output = anyhow::Result<()>> + Send + 'static> {
        self.call(
            thread.host,
            Name {
                thread: thread.message,
                name,
            },
        )
    }

    /// Takes one of `host`'s labels away, and off every thread.
    pub fn remove_label(
        &self,
        host: EndpointId,
        name: LabelName,
    ) -> Option<impl Future<Output = anyhow::Result<()>> + Send + 'static> {
        self.call(host, RemoveLabel { name })
    }

    /// The host answered a delivery, or could not be reached: what follows
    /// ([`Then`]).
    pub fn delivered(
        &mut self,
        endpoint: EndpointId,
        answer: anyhow::Result<Result<Receipt, String>>,
    ) -> Then {
        match answer {
            Ok(Ok(receipt)) => {
                self.outbox.posted(endpoint, receipt);
                self.finish_posted(endpoint).into()
            }
            Ok(Err(reason)) => {
                let (id, kept) = self.outbox.refuse(endpoint, reason.clone());
                let what = match self.sending_unsent(endpoint, id) {
                    // Its words stay its opening, marked with why, to be
                    // written again in place; what was written after them
                    // stays its draft. The outbox lets them go.
                    Some(unsent) => {
                        let (_, kept) = self
                            .outbox
                            .withdraw_refused(id)
                            .expect("the refused post is in the outbox");
                        self.cache.write_outbox(endpoint, kept);
                        let thread = self.unsent.get_mut(&unsent).expect("it is sending");
                        thread.state = UnsentState::Refused(reason.clone());
                        self.cache.write_unsent(unsent, Some(thread.clone()));
                        Sent::Unsent(unsent)
                    }
                    None => {
                        self.cache.write_outbox(endpoint, kept);
                        let (_, outgoing) = self.outbox.get(id).expect("a refusal stays");
                        Sent::Reply(ThreadId {
                            host: endpoint,
                            message: outgoing.parent().expect("a start is an unsent thread's"),
                        })
                    }
                };
                self.said.push(Said::Refused { what, reason });
                self.next_delivery(endpoint).into()
            }
            Err(error) => {
                // Not a refusal: the same client id goes again, after a
                // while or when the host says hello, and the host logs it
                // once.
                tracing::debug!(%error, "a post waits for its host");
                self.outbox.failed(endpoint);
                Then::Retry(endpoint)
            }
        }
    }

    /// [`Then::Retry`]'s wait is over: the host's oldest unsent post, unless
    /// one is on its way already, as after a hello.
    pub fn redeliver(&mut self, endpoint: EndpointId) -> Option<Delivery> {
        self.next_delivery(endpoint)
    }

    /// The unsent thread a post to `endpoint` under `client_id` was sent
    /// from, if one was.
    fn sending_unsent(&self, endpoint: EndpointId, client_id: u64) -> Option<UnsentId> {
        let id = UnsentId(client_id);
        (self.unsent.get(&id)?.state == UnsentState::Sending(endpoint)).then_some(id)
    }

    /// The local copy of a post goes once the host's log holds it; a
    /// receipt and the log entry arrive in either order. An unsent thread
    /// it was sent from goes with it, its thread the host's now.
    fn finish_posted(&mut self, endpoint: EndpointId) -> Option<Delivery> {
        let message = self.outbox.receipt(endpoint)?.message;
        self.chat(endpoint)?.message(message)?;
        let (client_id, outgoing, receipt, kept) = self.outbox.answered(endpoint)?;
        self.cache.write_outbox(endpoint, kept);
        if let Some(unsent) = self.sending_unsent(endpoint, client_id) {
            let reply = self
                .unsent
                .remove(&unsent)
                .map(|unsent| unsent.reply)
                .unwrap_or_default();
            self.cache.write_unsent(unsent, None);
            // A tangent's thread is the message it hangs under.
            let thread = match outgoing.delivery {
                outbox::Delivery::Mail { parent, .. } => parent,
                outbox::Delivery::Start { .. } | outbox::Delivery::Retry { .. } => receipt.message,
            };
            // What was written after it is the thread's draft now.
            let thread_id = ThreadId {
                host: endpoint,
                message: thread,
            };
            if !reply.is_empty() {
                let draft = self.draft(thread_id).clone().then(reply);
                self.set_draft(thread_id, draft);
            }
            self.said.push(Said::Started {
                unsent,
                thread: ThreadId {
                    host: endpoint,
                    message: thread,
                },
                text: rho_agent_types::content_text(&outgoing.content),
            });
        }
        self.next_delivery(endpoint)
    }

    /// The host's oldest unsent message, unless one is on its way.
    fn next_delivery(&mut self, endpoint: EndpointId) -> Option<Delivery> {
        let slot = self
            .hosts
            .values()
            .find(|slot| slot.endpoint == Some(endpoint))?;
        let (link, host_label) = (slot.link.clone(), slot.name.clone());
        let (client_id, outgoing) = self.outbox.next(endpoint)?;
        let Outgoing {
            labels,
            content,
            delivery,
            ..
        } = outgoing;
        let logged = |message| Receipt { message };
        let answer: BoxFuture<'static, anyhow::Result<Result<Receipt, String>>> = match delivery {
            outbox::Delivery::Mail { parent, settles } => {
                let post = Post {
                    client_id,
                    parent,
                    settles,
                    labels,
                    content,
                };
                Box::pin(link.run(move |dialer| async move {
                    Ok(refused(crate::stream::query(&dialer, post).await?).map(logged))
                }))
            }
            outbox::Delivery::Start { directives } => {
                let start = StartThread {
                    client_id,
                    labels,
                    directives,
                    content,
                    host_label,
                };
                Box::pin(link.run(move |dialer| async move {
                    let started = refused(crate::stream::query(&dialer, start).await?);
                    Ok(started.map(|started| Receipt {
                        message: started.thread,
                    }))
                }))
            }
            outbox::Delivery::Retry {
                failed_start,
                directives,
                ..
            } => {
                let retry = RetryStart {
                    client_id,
                    failed_start,
                    labels,
                    directives,
                    content,
                    host_label,
                };
                Box::pin(link.run(move |dialer| async move {
                    Ok(refused(crate::stream::query(&dialer, retry).await?).map(logged))
                }))
            }
        };
        Some(Delivery { endpoint, answer })
    }

    /// What came of what the user sent since this was last asked, oldest
    /// first.
    pub fn take_said(&mut self) -> Vec<Said> {
        std::mem::take(&mut self.said)
    }

    /// Whether something came of what the user sent that the window has
    /// not said yet.
    pub fn has_said(&self) -> bool {
        !self.said.is_empty()
    }
}

/// A thread's draft before the user writes any.
static NO_DRAFT: Draft = Draft {
    text: String::new(),
    pasted: Vec::new(),
    images: Vec::new(),
    changed: UnixMs(0),
};

/// A host's answer, its refusal as its reason.
fn refused<T: senax_encoder::Packer + senax_encoder::Unpacker>(
    answer: Answer<T>,
) -> Result<T, String> {
    match answer {
        Answer::Done(reply) => Ok(reply),
        Answer::Failed { reason } => Err(reason),
    }
}

impl crate::work::Mail for Mailbox {
    fn chat(&self, host: EndpointId) -> Option<&HostChat> {
        Mailbox::chat(self, host)
    }

    fn label_shown(&self, host: EndpointId, label: &LabelName) -> String {
        Mailbox::label_shown(self, host, label)
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{
        Address, ChatEvent, ChatRecord, ChatSeq, LabelBinding, RuntimeCatalogue, Voice,
    };

    use super::*;

    const HOST: HostId = HostId(0);
    const ENDPOINT: EndpointId = EndpointId([4; 32]);
    /// The thread [`attached`] holds, labelled `rho`.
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

    fn label(name: &str) -> LabelName {
        LabelName::parse(name).unwrap()
    }

    fn labelled(seq: u64, name: &str) -> ChatRecord {
        record(
            seq,
            ChatEvent::Label {
                name: label(name),
                binding: Some(LabelBinding::Tag),
            },
        )
    }

    fn tagged(seq: u64, thread: u64, labels: &[&str]) -> ChatRecord {
        record(
            seq,
            ChatEvent::Tagged {
                thread: MessageId(ChatSeq(thread)),
                labels: labels.iter().map(|name| label(name)).collect(),
            },
        )
    }

    fn draft(text: &str) -> Draft {
        Draft {
            text: text.into(),
            ..Draft::default()
        }
    }

    fn logged(seq: u64) -> anyhow::Result<Result<Receipt, String>> {
        Ok(Ok(Receipt {
            message: MessageId(ChatSeq(seq)),
        }))
    }

    fn refused(reason: &str) -> anyhow::Result<Result<Receipt, String>> {
        Ok(Err(reason.into()))
    }

    fn agent() -> rho_agent_types::AgentId {
        rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(0)).unwrap()
    }

    /// What runtimes an agent may switch to is the host's word, from its
    /// hello; a host that never said hello offers none, and one that did
    /// offers what it said after a restart, before it says hello again.
    #[test]
    fn the_runtimes_are_what_the_host_said_in_its_last_hello() {
        let dir = tempfile::tempdir().unwrap();
        let said = RuntimeCatalogue {
            choices: RuntimeCatalogue::host().choices[..1].to_vec(),
        };
        {
            let db = rho_db::client::open(dir.path()).unwrap();
            let (mut mailbox, _events) = Mailbox::open(db).unwrap();
            mailbox.streams(HOST, "lab", None, &Link::detached());
            assert!(mailbox.runtime_catalogue(ENDPOINT).is_none());
            mailbox.heard(MailEvent::Hello {
                host: HOST,
                endpoint: ENDPOINT,
                head: ChatSeq(0),
                fresh: false,
                runtimes: said.clone(),
            });
            assert_eq!(mailbox.runtime_catalogue(ENDPOINT), Some(&said));
            mailbox.cache.flush();
        }
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HOST, "lab", Some(ENDPOINT), &Link::detached());
        assert_eq!(mailbox.runtime_catalogue(ENDPOINT), Some(&said), "away");
    }

    /// The copy holds a host's whole log only once its session said hello
    /// and the records up to the head it said are in: before that a
    /// thread missing from it may still come.
    #[test]
    fn a_log_is_caught_up_once_it_reads_the_head_its_hello_said() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HOST, "lab", Some(ENDPOINT), &Link::detached());
        assert!(!mailbox.caught_up(ENDPOINT), "no hello yet");
        mailbox.heard(MailEvent::Hello {
            host: HOST,
            endpoint: ENDPOINT,
            head: ChatSeq(2),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert!(!mailbox.caught_up(ENDPOINT), "the log runs to 2");
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(1, None, Address::User, "one")],
        });
        assert!(!mailbox.caught_up(ENDPOINT), "1 of 2 read");
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(2, None, Address::User, "two")],
        });
        assert!(mailbox.caught_up(ENDPOINT));
    }

    /// A host the copy holds nothing of is unknown until its log catches
    /// up, even one that says it holds nothing; one the copy holds is
    /// known from the copy before it answers.
    #[test]
    fn a_host_the_copy_holds_nothing_of_is_unknown_until_it_catches_up() {
        const OTHER: HostId = HostId(2);
        let other = EndpointId([8; 32]);
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HOST, "lab", Some(ENDPOINT), &Link::detached());
        mailbox.streams(OTHER, "reef", None, &Link::detached());
        let unknown = |mailbox: &Mailbox| {
            let mut unknown = mailbox.unknown_hosts();
            unknown.sort_by_key(|host| host.0);
            unknown
        };
        assert_eq!(unknown(&mailbox), [HOST, OTHER], "nothing heard of either");

        mailbox.heard(MailEvent::Hello {
            host: HOST,
            endpoint: ENDPOINT,
            head: ChatSeq(1),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert_eq!(unknown(&mailbox), [HOST, OTHER], "its log is not in");
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(1, None, Address::User, "one")],
        });
        assert_eq!(unknown(&mailbox), [OTHER]);

        mailbox.heard(MailEvent::Hello {
            host: OTHER,
            endpoint: other,
            head: ChatSeq::ZERO,
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert_eq!(unknown(&mailbox), [], "an empty log, said so");
    }

    /// A host whose address says whose log it carries is called by the
    /// name it is attached under before it ever answers, as when it is
    /// away; its hello still says last.
    #[test]
    fn an_away_host_is_called_by_its_name_before_it_answers() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HOST, "gpu-box", Some(ENDPOINT), &Link::detached());
        assert_eq!(mailbox.host_name(ENDPOINT), "gpu-box");
        assert_eq!(mailbox.host_of(ENDPOINT), Some(HOST));
        let moved = EndpointId([9; 32]);
        mailbox.heard(MailEvent::Hello {
            host: HOST,
            endpoint: moved,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert_eq!(mailbox.host_of(moved), Some(HOST));
        assert_eq!(mailbox.host_of(ENDPOINT), None);
        // Without an address that says, only the hello does.
        let other = HostId(1);
        mailbox.streams(other, "lab", None, &Link::detached());
        assert_eq!(mailbox.host_name(ENDPOINT), ENDPOINT.to_string());
    }

    /// A mailbox attached to one host, `lab`, whose session has said
    /// hello, with a label `rho` (1) and a thread carrying it (2).
    fn attached(dir: &std::path::Path) -> Mailbox {
        let db = rho_db::client::open(dir).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HOST, "lab", None, &Link::detached());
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
                labelled(1, "rho"),
                posted(2, None, Address::User, "a thread"),
                tagged(3, 2, &["rho"]),
            ],
        });
        mailbox
    }

    /// A second host, `box`, with labels `rho` and `kelp`, and a thread
    /// (3) carrying both.
    fn attach_box(mailbox: &mut Mailbox) -> EndpointId {
        let host = HostId(1);
        let endpoint = EndpointId([5; 32]);
        mailbox.streams(host, "box", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host,
            endpoint,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        mailbox.heard(MailEvent::Records {
            host,
            records: vec![
                labelled(1, "rho"),
                labelled(2, "kelp"),
                posted(3, None, Address::User, "on the box"),
                tagged(4, 3, &["kelp", "rho"]),
            ],
        });
        endpoint
    }

    /// A label one host has is shown by its name; one two hosts have is
    /// shown with its host, and a bare name means both.
    #[test]
    fn a_label_two_hosts_have_is_shown_with_its_host() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        assert_eq!(mailbox.labels_shown(THREAD), ["rho"]);
        assert_eq!(mailbox.resolve_label(":rho"), [(ENDPOINT, label("rho"))]);
        let boxed = attach_box(&mut mailbox);
        let on_box = ThreadId {
            host: boxed,
            message: MessageId(ChatSeq(3)),
        };
        assert_eq!(mailbox.labels_shown(THREAD), ["rho@lab"]);
        assert_eq!(mailbox.labels_shown(on_box), ["kelp", "rho@box"]);
        assert_eq!(
            mailbox
                .labels()
                .into_iter()
                .map(|(host, name, shown)| (host, name.as_str().to_owned(), shown))
                .collect::<Vec<_>>(),
            [
                (boxed, "kelp".to_owned(), "kelp".to_owned()),
                (boxed, "rho".to_owned(), "rho@box".to_owned()),
                (ENDPOINT, "rho".to_owned(), "rho@lab".to_owned()),
            ]
        );
        let mut both = mailbox.resolve_label("rho");
        both.sort();
        assert_eq!(both, [(ENDPOINT, label("rho")), (boxed, label("rho"))]);
        assert_eq!(mailbox.resolve_label("rho@box"), [(boxed, label("rho"))]);
        assert_eq!(mailbox.label_shown(boxed, &label("kelp")), "kelp");
    }

    fn local(mailbox: &Mailbox) -> Vec<(String, OutgoingState)> {
        mailbox
            .local_in(THREAD)
            .into_iter()
            .map(|(_, outgoing)| {
                (
                    rho_agent_types::content_text(&outgoing.content),
                    outgoing.state.clone(),
                )
            })
            .collect()
    }

    /// The host's receipt comes before its log has the reply: the local
    /// copy stays until the log does, and only then does the next reply
    /// go, so the log holds them in the order written. A reply carries
    /// the labels its words named.
    #[test]
    fn a_reply_leaves_the_outbox_when_the_log_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        mailbox.set_draft(THREAD, draft("first"));
        let delivery = mailbox
            .reply(
                THREAD,
                vec![label("flaky")],
                "first".into(),
                None,
                Written::Draft,
            )
            .expect("sent at once");
        assert_eq!(delivery.endpoint, ENDPOINT);
        assert_eq!(
            mailbox.draft(THREAD),
            &Draft::default(),
            "sending spends the draft"
        );
        assert_eq!(mailbox.local_in(THREAD)[0].1.labels, [label("flaky")]);
        assert!(
            mailbox
                .reply(THREAD, Vec::new(), "second".into(), None, Written::Draft)
                .is_none(),
            "one post per host at a time"
        );
        let after_receipt = mailbox.delivered(ENDPOINT, logged(4));
        assert!(
            matches!(after_receipt, Then::Wait),
            "the log has not caught up yet"
        );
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
        assert!(!mailbox.has_said(), "a reply is no thread started");
    }

    /// A host that could not be reached is not a refusal: the reply stays
    /// queued and goes again after a while, or sooner when the host says
    /// hello; never twice at once.
    #[test]
    fn an_unreached_host_gets_the_reply_again_after_a_while_or_on_its_next_hello() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        mailbox
            .reply(THREAD, Vec::new(), "hello?".into(), None, Written::Draft)
            .expect("sent at once");
        let after = mailbox.delivered(ENDPOINT, Err(anyhow::anyhow!("timed out")));
        assert!(matches!(after, Then::Retry(ENDPOINT)), "tried again later");
        assert_eq!(
            local(&mailbox),
            [("hello?".to_owned(), OutgoingState::Queued)]
        );
        // Its session stayed up: no hello comes, and the wait sends it.
        let again = mailbox
            .redeliver(ENDPOINT)
            .expect("the wait sends it again");
        assert_eq!(again.endpoint, ENDPOINT);
        assert!(mailbox.redeliver(ENDPOINT).is_none(), "one on its way");
        // Unreached again, a hello sends it before the wait is over, and
        // the wait then finds it on its way.
        let after = mailbox.delivered(ENDPOINT, Err(anyhow::anyhow!("not connected")));
        assert!(matches!(after, Then::Retry(ENDPOINT)));
        let again = mailbox.heard(MailEvent::Hello {
            host: HOST,
            endpoint: ENDPOINT,
            head: ChatSeq(3),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert!(again.is_some(), "the hello sends it again");
        assert!(mailbox.redeliver(ENDPOINT).is_none(), "not twice at once");
    }

    /// An unsent thread sent as a start waits as sent: its words do not
    /// change and it cannot be let go. It becomes its thread once the
    /// host's log holds the thread, not on the receipt alone, and the
    /// window hears so once, with the label the start made.
    #[test]
    fn a_started_thread_is_said_once_when_the_log_holds_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let id = mailbox.new_unsent(Unsent::new(Some(THREAD), None));
        assert!(mailbox.unsent(id).unwrap().is_empty(), "opened blank");
        mailbox.set_unsent_draft(id, draft(":rho fix the tide"));
        assert!(!mailbox.unsent(id).unwrap().is_empty());
        let delivery = mailbox.start_thread(
            id,
            ENDPOINT,
            vec![label("rho")],
            Directives::default(),
            "fix the tide".into(),
        );
        assert!(delivery.is_some(), "sent at once");
        assert_eq!(
            mailbox.unsent(id).unwrap().state,
            UnsentState::Sending(ENDPOINT)
        );
        assert!(
            mailbox
                .start_thread(id, ENDPOINT, Vec::new(), Directives::default(), "x".into())
                .is_none(),
            "sent once"
        );
        mailbox.set_unsent_draft(id, draft("changed"));
        assert_eq!(
            mailbox.unsent(id).unwrap().draft,
            draft(":rho fix the tide")
        );
        assert!(!mailbox.discard_unsent(id), "a sent thread is not let go");
        mailbox.delivered(
            ENDPOINT,
            Ok(Ok(Receipt {
                message: MessageId(ChatSeq(9)),
            })),
        );
        assert!(!mailbox.has_said(), "the log has not caught up yet");
        assert!(mailbox.unsent(id).is_some());
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(9, None, Address::User, "fix the tide")],
        });
        assert_eq!(
            mailbox.take_said(),
            [Said::Started {
                unsent: id,
                thread: ThreadId {
                    host: ENDPOINT,
                    message: MessageId(ChatSeq(9)),
                },
                text: "fix the tide".into(),
            }]
        );
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(10, Some(9), Address::User, "more")],
        });
        assert!(mailbox.take_said().is_empty(), "said once");
        assert!(mailbox.unsent(id).is_none());
        mailbox.cache.flush();
        drop(mailbox);
        let (mailbox, _) = Mailbox::open(rho_db::client::open(dir.path()).unwrap()).unwrap();
        assert_eq!(mailbox.unsents().count(), 0, "gone from the copy too");
    }

    /// A forked tangent goes to the host of the message it hangs under,
    /// as its first words there, and is that message's tangent once
    /// logged; it is no start.
    #[test]
    fn a_tangent_is_sent_under_its_message_and_becomes_its_thread() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(4, Some(2), Address::Agent(agent()), "two ways")],
        });
        let under = ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(4)),
        };
        let id = mailbox.new_unsent(Unsent::new(Some(THREAD), Some(under)));
        assert!(
            mailbox
                .start_thread(id, ENDPOINT, Vec::new(), Directives::default(), "x".into())
                .is_none(),
            "a tangent is not a start"
        );
        let delivery = mailbox
            .send_tangent(id, vec![label("rho")], "the other way".into())
            .expect("sent at once");
        assert_eq!(delivery.endpoint, ENDPOINT);
        assert_eq!(
            mailbox.outbox.get(id.0).unwrap().1.delivery,
            outbox::Delivery::Mail {
                parent: under.message,
                settles: None
            }
        );
        mailbox.delivered(ENDPOINT, logged(5));
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(5, Some(4), Address::User, "the other way")],
        });
        assert_eq!(
            mailbox.take_said(),
            [Said::Started {
                unsent: id,
                thread: under,
                text: "the other way".into(),
            }]
        );
    }

    /// What is written after a start is sent is the thread's draft: it
    /// becomes the host thread's draft once the log holds the thread, and
    /// stays the draft, apart from the words, when the host refuses them.
    #[test]
    fn words_written_after_a_start_follow_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let started = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(started, draft(":rho fix the tide"));
        mailbox
            .start_thread(
                started,
                ENDPOINT,
                vec![label("rho")],
                Directives::default(),
                "fix the tide".into(),
            )
            .expect("sent at once");
        mailbox.set_unsent_draft(started, draft("and the clock"));
        let unsent = mailbox.unsent(started).unwrap();
        assert_eq!(unsent.draft, draft(":rho fix the tide"), "as sent");
        assert_eq!(unsent.writing(), &draft("and the clock"));
        mailbox.delivered(ENDPOINT, logged(9));
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(9, None, Address::User, "fix the tide")],
        });
        let thread = ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(9)),
        };
        assert!(mailbox.unsent(started).is_none());
        assert_eq!(mailbox.draft(thread), &draft("and the clock"));

        let refused_start = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(refused_start, draft(":tide check"));
        mailbox.start_thread(
            refused_start,
            ENDPOINT,
            Vec::new(),
            Directives::default(),
            "check".into(),
        );
        mailbox.set_unsent_draft(refused_start, draft("then this"));
        mailbox.delivered(ENDPOINT, refused("no"));
        let unsent = mailbox.unsent(refused_start).unwrap();
        assert_eq!(unsent.state, UnsentState::Refused("no".into()));
        assert_eq!(unsent.draft, draft(":tide check"), "its opening");
        assert_eq!(unsent.writing(), &draft("then this"));
        mailbox.cache.flush();
        drop(mailbox);
        let (mailbox, _) = Mailbox::open(rho_db::client::open(dir.path()).unwrap()).unwrap();
        assert_eq!(mailbox.draft(thread), &draft("and the clock"));
        let unsent = mailbox.unsent(refused_start).unwrap();
        assert_eq!(unsent.draft, draft(":tide check"));
        assert_eq!(unsent.writing(), &draft("then this"));
    }

    /// `discard thread` lets a start go while it waits for an away host,
    /// from the outbox too, so nothing posts it later; one on its way may
    /// be logged already and stays.
    #[test]
    fn a_queued_start_is_discarded_but_one_on_its_way_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let first = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(first, draft("first"));
        let second = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(second, draft("second"));
        for id in [first, second] {
            mailbox.start_thread(id, ENDPOINT, Vec::new(), Directives::default(), "go".into());
        }
        assert!(!mailbox.discard_unsent(first), "on its way");
        assert!(mailbox.discard_unsent(second), "queued behind it");
        assert!(mailbox.unsent(second).is_none());
        assert!(mailbox.outbox.get(second.0).is_none());
        assert!(mailbox.outbox.get(first.0).is_some());
        // The host was not reached: the first waits too, and goes.
        assert!(matches!(
            mailbox.delivered(ENDPOINT, Err(anyhow::anyhow!("away"))),
            Then::Retry(ENDPOINT)
        ));
        assert!(mailbox.discard_unsent(first));
        assert!(mailbox.outbox.hosts().is_empty(), "nothing left to post");
        assert!(mailbox.redeliver(ENDPOINT).is_none(), "the wait finds none");
        mailbox.cache.flush();
        drop(mailbox);
        let (mailbox, _) = Mailbox::open(rho_db::client::open(dir.path()).unwrap()).unwrap();
        assert_eq!(mailbox.unsents().count(), 0);
        assert!(local(&mailbox).is_empty());
    }

    /// A refusal is the host's answer. A refused reply stays readable,
    /// marked, and is said of its thread; a refused start keeps its words
    /// as its opening, marked with why, apart from what was written after
    /// them, which stays its draft, and leaves the outbox; and the next
    /// post goes after each.
    #[test]
    fn a_refused_start_keeps_its_words_and_a_refused_reply_stays_marked() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        mailbox
            .reply(THREAD, Vec::new(), "no".into(), None, Written::Draft)
            .expect("sent at once");
        let id = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(id, draft(":tide check"));
        assert!(
            mailbox
                .start_thread(
                    id,
                    ENDPOINT,
                    vec![label("tide")],
                    Directives::default(),
                    "check".into()
                )
                .is_none(),
            "the reply is on its way"
        );
        mailbox.reply(THREAD, Vec::new(), "yes".into(), None, Written::Draft);
        mailbox.set_unsent_draft(id, draft("and log it"));
        let next = mailbox.delivered(ENDPOINT, refused("thread is closed"));
        assert!(matches!(next, Then::Deliver(_)), "the start goes next");
        let next = mailbox.delivered(ENDPOINT, refused("no label tide"));
        assert!(matches!(next, Then::Deliver(_)), "the last reply goes next");
        assert_eq!(
            mailbox.take_said(),
            [
                Said::Refused {
                    what: Sent::Reply(THREAD),
                    reason: "thread is closed".into()
                },
                Said::Refused {
                    what: Sent::Unsent(id),
                    reason: "no label tide".into()
                },
            ]
        );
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
        assert!(
            mailbox.outbox.get(id.0).is_none(),
            "the start left the outbox"
        );
        let refused_start = UnsentState::Refused("no label tide".into());
        let unsent = mailbox.unsent(id).unwrap();
        assert_eq!(unsent.state, refused_start);
        assert_eq!(unsent.draft, draft(":tide check"), "its opening");
        assert_eq!(unsent.writing(), &draft("and log it"), "its draft");
        mailbox.cache.flush();
        drop(mailbox);
        let (mut mailbox, _) = Mailbox::open(rho_db::client::open(dir.path()).unwrap()).unwrap();
        let unsent = mailbox.unsent(id).unwrap();
        assert_eq!(
            unsent.state, refused_start,
            "the thread still says it failed"
        );
        assert_eq!(unsent.writing(), &draft("and log it"));
        assert!(mailbox.outbox.get(id.0).is_none());
        // Its opening written again, it goes as it now reads, and no
        // longer says it failed; its draft stays what followed.
        mailbox
            .write_opening_again(id, draft(":rho check"))
            .expect("refused, it is the user's to send again");
        mailbox.start_thread(
            id,
            ENDPOINT,
            Vec::new(),
            Directives::default(),
            "check".into(),
        );
        let unsent = mailbox.unsent(id).unwrap();
        assert_eq!(unsent.state, UnsentState::Sending(ENDPOINT));
        assert_eq!(unsent.draft, draft(":rho check"));
        assert_eq!(unsent.writing(), &draft("and log it"));
    }

    /// A queued start's opening written again replaces it: what waited
    /// for its first host is taken back, and the words as they now read
    /// go to the host they name, once, what was written after them still
    /// its draft. Once on its way, it stays as it was.
    #[test]
    fn a_queued_start_written_again_goes_once_to_the_host_it_now_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let other = EndpointId([7; 32]);
        let starts = |mailbox: &Mailbox, host| {
            (mailbox.outbox.local_under(host, None).into_iter())
                .map(|(_, outgoing)| {
                    let text = rho_agent_types::content_text(&outgoing.content);
                    (text, outgoing.delivery.clone())
                })
                .collect::<Vec<_>>()
        };
        let on = |model: &str| Directives {
            model: Some(rho_agent_types::RuntimeLabel::parse(model).unwrap()),
            ..Directives::default()
        };
        let start = |model: &str| outbox::Delivery::Start {
            directives: on(model),
        };
        // A reply on its way holds the start in the queue behind it.
        mailbox
            .reply(THREAD, Vec::new(), "first".into(), None, Written::Draft)
            .expect("sent at once");
        let id = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(id, draft("audit retries"));
        mailbox.start_thread(
            id,
            ENDPOINT,
            Vec::new(),
            on("fable-high"),
            "audit retries".into(),
        );
        mailbox.set_unsent_draft(id, draft("and log it"));
        assert_eq!(starts(&mailbox, ENDPOINT).len(), 1, "queued for its host");

        mailbox
            .write_opening_again(id, draft(":host moon audit the retries"))
            .expect("still queued");
        mailbox.start_thread(
            id,
            other,
            Vec::new(),
            on("sol-high"),
            "audit the retries".into(),
        );
        assert_eq!(
            starts(&mailbox, ENDPOINT),
            [],
            "its first host gets nothing"
        );
        assert_eq!(
            starts(&mailbox, other),
            [("audit the retries".to_owned(), start("sol-high"))],
            "the new host gets it once, as it now reads"
        );
        let unsent = mailbox.unsent(id).unwrap();
        assert_eq!(unsent.state, UnsentState::Sending(other));
        assert_eq!(unsent.writing(), &draft("and log it"), "its draft stays");

        // On its way, it is the host's already: nothing changes.
        let _ = mailbox.delivered(ENDPOINT, refused("thread is closed"));
        let sent = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(sent, draft("go"));
        mailbox
            .start_thread(
                sent,
                ENDPOINT,
                Vec::new(),
                Directives::default(),
                "go".into(),
            )
            .expect("posted at once");
        assert_eq!(
            mailbox.write_opening_again(sent, draft("stop")),
            Err(Some(ENDPOINT))
        );
        assert_eq!(mailbox.unsent(sent).unwrap().draft, draft("go"));
        assert_eq!(starts(&mailbox, ENDPOINT).len(), 1);
    }

    /// A start the host could not begin leaves a `failed` stop: the newest
    /// is what a reply retries, until an agent takes the thread up. A
    /// retry in the outbox settles the stop's card.
    #[test]
    fn a_failed_start_is_retried_until_an_agent_joins() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let thread = ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(4)),
        };
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![
                posted(4, None, Address::User, "start"),
                posted(5, Some(4), Address::StartFailed, "no such repo"),
                posted(6, Some(4), Address::User, "hm"),
            ],
        });
        assert_eq!(mailbox.failed_start(thread), Some(MessageId(ChatSeq(5))));
        assert_eq!(mailbox.failed_start(THREAD), None, "nothing failed there");
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(7, Some(4), Address::StartFailed, "still none")],
        });
        assert_eq!(
            mailbox.failed_start(thread),
            Some(MessageId(ChatSeq(7))),
            "the newest"
        );
        let carded = |mailbox: &Mailbox| {
            mailbox
                .claims(&Marks::default())
                .iter()
                .any(|claim| claim.address == thread.address())
        };
        assert!(carded(&mailbox), "a failed start wants the user");
        mailbox.retry_start(
            thread,
            MessageId(ChatSeq(7)),
            Vec::new(),
            Directives::default(),
            "try ~/src/tide".into(),
            Written::Draft,
        );
        assert!(!carded(&mailbox), "the retry answers it");
        assert_eq!(
            mailbox.failed_start(thread),
            None,
            "a reply while the retry is on its way is a reply"
        );
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![{
                let mut retry = posted(8, Some(4), Address::User, "try ~/src/tide");
                if let ChatEvent::Posted { retry_of, .. } = &mut retry.event {
                    *retry_of = Some(MessageId(ChatSeq(7)));
                }
                retry
            }],
        });
        assert_eq!(
            mailbox.failed_start(thread),
            None,
            "nor while the logged retry runs"
        );
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![posted(9, Some(4), Address::StartFailed, "and again")],
        });
        assert_eq!(
            mailbox.failed_start(thread),
            Some(MessageId(ChatSeq(9))),
            "a retry refused leaves a stop to answer"
        );
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![record(
                10,
                ChatEvent::Joined {
                    thread: thread.message,
                    agent: agent(),
                },
            )],
        });
        assert_eq!(mailbox.failed_start(thread), None, "an agent took it up");
    }

    /// A refused reply written again in place goes again as written, and
    /// leaves the outbox, on disk too, without touching the draft; sent
    /// empty, it only leaves. The reply still queued stays.
    #[test]
    fn a_refused_reply_written_again_in_place_goes_again_and_leaves_the_draft() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut mailbox = attached(dir.path());
            assert_eq!(mailbox.refused_reply(THREAD), None, "nothing refused");
            mailbox.reply(THREAD, Vec::new(), "no".into(), None, Written::Draft);
            mailbox.reply(THREAD, Vec::new(), "yes".into(), None, Written::Draft);
            mailbox.reply(THREAD, Vec::new(), "maybe".into(), None, Written::Draft);
            mailbox.delivered(ENDPOINT, refused("thread is closed"));
            mailbox.delivered(ENDPOINT, refused("thread is closed"));
            mailbox.set_draft(THREAD, draft("half a thought"));
            let newest = mailbox.refused_reply(THREAD).expect("refused");
            assert_eq!(mailbox.refused(THREAD, newest), Some(draft("yes")));
            let other = ThreadId {
                host: ENDPOINT,
                message: MessageId(ChatSeq(99)),
            };
            assert_eq!(mailbox.refused(other, newest), None, "not that thread's");
            mailbox.reply(
                THREAD,
                Vec::new(),
                "yes, now".into(),
                None,
                Written::Refused(newest),
            );
            assert_eq!(mailbox.draft(THREAD), &draft("half a thought"));
            let oldest = mailbox.refused_reply(THREAD).expect("the other one");
            assert_eq!(mailbox.refused(THREAD, oldest), Some(draft("no")));
            assert!(mailbox.drop_refused(THREAD, oldest));
            assert!(!mailbox.drop_refused(THREAD, oldest), "gone already");
            assert_eq!(mailbox.refused_reply(THREAD), None);
            assert_eq!(
                local(&mailbox),
                [
                    ("maybe".to_owned(), OutgoingState::Queued),
                    ("yes, now".to_owned(), OutgoingState::Queued)
                ]
            );
            mailbox.cache.flush();
        }
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mailbox, _events) = Mailbox::open(db).unwrap();
        // Written in the same millisecond, they read back in either order.
        let mut kept = local(&mailbox);
        kept.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            kept,
            [
                ("maybe".to_owned(), OutgoingState::Queued),
                ("yes, now".to_owned(), OutgoingState::Queued)
            ],
            "the copy follows"
        );
        assert_eq!(mailbox.draft(THREAD), &draft("half a thought"));
    }

    /// A reply carries the images its draft holds after its words, and a
    /// start the images of its unsent thread; refused and written again in
    /// place, a reply keeps its images, through a restart.
    #[test]
    fn the_images_a_draft_holds_go_with_its_words() {
        let dir = tempfile::tempdir().unwrap();
        let image = |byte: u8| DraftImage::new("image/png".into(), vec![byte; 2].into());
        let part = |byte: u8| ContentPart::Image {
            media_type: "image/png".into(),
            data: vec![byte; 2],
            name: None,
        };
        let pictured = Draft {
            text: "see".into(),
            pasted: Vec::new(),
            images: vec![image(1), image(2)],
            ..Draft::default()
        };
        {
            let mut mailbox = attached(dir.path());
            mailbox.set_draft(THREAD, pictured.clone());
            mailbox.reply(THREAD, Vec::new(), "see".into(), None, Written::Draft);
            assert_eq!(
                mailbox.local_in(THREAD)[0].1.content,
                [ContentPart::Text { text: "see".into() }, part(1), part(2)]
            );
            assert_eq!(mailbox.draft(THREAD), &Draft::default());
            mailbox.delivered(ENDPOINT, refused("image too large"));

            let id = mailbox.new_unsent(Unsent::new(None, None));
            let alone = Draft {
                images: vec![image(3)],
                ..Draft::default()
            };
            mailbox.set_unsent_draft(id, alone);
            mailbox.start_thread(
                id,
                ENDPOINT,
                Vec::new(),
                Directives::default(),
                String::new(),
            );
            let (_, start) = mailbox.outbox.get(id.0).expect("in the outbox");
            assert_eq!(start.content, [part(3)], "an image alone says no words");
            mailbox.cache.flush();
        }
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        let refused = mailbox
            .refused_reply(THREAD)
            .expect("kept through a restart");
        assert_eq!(mailbox.refused(THREAD, refused), Some(pictured));
        mailbox.reply(
            THREAD,
            Vec::new(),
            "see these".into(),
            None,
            Written::Refused(refused),
        );
        assert_eq!(
            mailbox.local_in(THREAD)[0].1.content,
            [
                ContentPart::Text {
                    text: "see these".into()
                },
                part(1),
                part(2)
            ]
        );
    }

    /// What is unsent and what is drafted survive a restart: the copy
    /// holds them, pasted ranges and all, a `🔒` local thread's draft
    /// beside them, and the next hello sends what waits, a sent unsent
    /// thread too.
    #[test]
    fn unsent_threads_replies_and_drafts_outlive_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let pasted = Draft {
            text: "see: a log".into(),
            pasted: vec![0..3, 5..10],
            images: Vec::new(),
            ..Draft::default()
        };
        let note = LocalThreadId::from_rest(&format!("{:032x}", 9)).unwrap();
        let (writing, sending) = {
            let mut mailbox = attached(dir.path());
            mailbox.reply(THREAD, Vec::new(), "kept".into(), None, Written::Draft);
            mailbox.set_draft(THREAD, pasted.clone());
            mailbox.set_local_draft(note, draft("mine alone"));
            let writing = mailbox.new_unsent(Unsent::new(Some(THREAD), None));
            mailbox.set_unsent_draft(writing, draft(":rho half"));
            let sending = mailbox.new_unsent(Unsent::new(None, None));
            mailbox.start_thread(
                sending,
                ENDPOINT,
                Vec::new(),
                Directives::default(),
                "go".into(),
            );
            let empty = mailbox.new_unsent(Unsent::new(None, None));
            assert!(mailbox.discard_unsent(empty));
            mailbox.cache.flush();
            (writing, sending)
        };
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        assert_eq!(mailbox.draft(THREAD), &pasted);
        assert_eq!(mailbox.local_draft(note), &draft("mine alone"));
        let unsent: Vec<_> = mailbox
            .unsents()
            .map(|(id, unsent)| (id, unsent.draft.text.clone(), unsent.state.clone()))
            .collect();
        let mut expected = vec![
            (writing, ":rho half".to_owned(), UnsentState::Writing),
            (sending, String::new(), UnsentState::Sending(ENDPOINT)),
        ];
        expected.sort_by_key(|(id, ..)| *id);
        assert_eq!(unsent, expected);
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
        mailbox.streams(HOST, "lab", None, &Link::detached());
        let sent = mailbox.heard(MailEvent::Hello {
            host: HOST,
            endpoint: ENDPOINT,
            head: ChatSeq(3),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        assert!(sent.is_some());
        assert_eq!(
            mailbox.outbox.get(sending.0).map(|(host, _)| host),
            Some(ENDPOINT),
            "the start waits in the outbox too"
        );
    }

    /// A Draft is stamped as its words change, never as it is written
    /// back as it was, whatever stamp it is handed with, and keeps its
    /// stamp through a restart: when a thread's words last changed is
    /// when its card waits from, and what done holds until.
    #[test]
    fn a_draft_knows_when_its_words_last_changed() {
        let dir = tempfile::tempdir().unwrap();
        let note = LocalThreadId::from_rest(&format!("{:032x}", 9)).unwrap();
        let handed = |text: &str| Draft {
            changed: UnixMs(1),
            ..draft(text)
        };
        let before = UnixMs::now();
        let (changed, local, unsent) = {
            let mut mailbox = attached(dir.path());
            mailbox.set_draft(THREAD, handed("half"));
            let changed = mailbox.draft(THREAD).changed;
            assert!(changed >= before, "stamped now, not as handed");
            mailbox.set_draft(THREAD, handed("half"));
            assert_eq!(mailbox.draft(THREAD).changed, changed, "the same words");
            std::thread::sleep(std::time::Duration::from_millis(5));
            mailbox.set_draft(THREAD, handed("half more"));
            let first = changed;
            let changed = mailbox.draft(THREAD).changed;
            assert!(changed > first, "other words, a later stamp");
            mailbox.set_local_draft(note, handed("mine"));
            let id = mailbox.new_unsent(Unsent::new(None, None));
            mailbox.set_unsent_draft(id, handed("a start"));
            mailbox.cache.flush();
            let local = mailbox.local_draft(note).changed;
            let unsent = mailbox.unsent(id).unwrap().draft.changed;
            assert!(local >= before && unsent >= before);
            (changed, local, (id, unsent))
        };
        std::thread::sleep(std::time::Duration::from_millis(5));
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mailbox, _events) = Mailbox::open(db).unwrap();
        assert_eq!(mailbox.draft(THREAD).changed, changed);
        assert_eq!(mailbox.local_draft(note).changed, local);
        assert_eq!(mailbox.unsent(unsent.0).unwrap().draft.changed, unsent.1);
    }

    /// Detaching a host lets its mail go but keeps what the user wrote:
    /// the draft and the unsent reply.
    #[test]
    fn a_detached_host_takes_its_mail_and_leaves_the_users_words() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        mailbox.reply(THREAD, Vec::new(), "kept".into(), None, Written::Draft);
        mailbox.set_draft(THREAD, draft("half written"));
        assert_eq!(mailbox.host_of(ENDPOINT), Some(HOST));
        assert_eq!(mailbox.detached(HOST), Some(ENDPOINT));
        assert!(mailbox.chat(ENDPOINT).is_none(), "its log is gone");
        assert_eq!(mailbox.host_of(ENDPOINT), None);
        assert_eq!(mailbox.draft(THREAD), &draft("half written"));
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
            mailbox.reply(THREAD, Vec::new(), "kept".into(), None, Written::Draft);
            mailbox.set_draft(THREAD, draft("half written"));
            mailbox.cache.flush();
        }
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, unread) = Mailbox::start(db).unwrap();
        assert!(!mailbox.is_read());
        assert_eq!(mailbox.draft(THREAD), &draft("half written"));
        assert!(mailbox.chat(ENDPOINT).is_none(), "no log before it is read");
        assert!(local(&mailbox).is_empty());
        let logs = std::thread::spawn(move || unread.read()).join().unwrap();
        let (_events, deliveries) = mailbox.read_in(logs);
        assert!(deliveries.is_empty(), "no host said hello");
        assert!(mailbox.is_read());
        assert_eq!(
            mailbox
                .chat(ENDPOINT)
                .and_then(|chat| chat.name(THREAD.message)),
            Some("a thread".to_owned())
        );
        assert_eq!(mailbox.labels_shown(THREAD), ["rho"], "its labels too");
        assert_eq!(
            local(&mailbox),
            [("kept".to_owned(), OutgoingState::Queued)]
        );
    }

    /// A host's catch-up that arrives while the logs are read is folded
    /// with them, off the window: the mailbox starts with the mail as the
    /// host has it, the copy and the cursor hold it, the hello is heard
    /// (the kept reply goes), and what comes after waits for the window.
    #[test]
    fn a_catch_up_sent_while_the_logs_are_read_is_folded_with_them() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut mailbox = attached(dir.path());
            mailbox.reply(THREAD, Vec::new(), "kept".into(), None, Written::Draft);
            mailbox.cache.flush();
        }
        let start = || {
            let db = rho_db::client::open(dir.path()).unwrap();
            let (mut mailbox, unread) = Mailbox::start(db).unwrap();
            mailbox.streams(HOST, "lab", None, &Link::detached());
            (mailbox, unread)
        };
        let hello = |fresh| MailEvent::Hello {
            host: HOST,
            endpoint: ENDPOINT,
            head: ChatSeq(9),
            fresh,
            runtimes: RuntimeCatalogue::host(),
        };
        let text = |mailbox: &Mailbox, seq| {
            mailbox
                .chat(ENDPOINT)
                .and_then(|chat| chat.message(MessageId(ChatSeq(seq))))
                .map(|mail| mail.text())
        };

        let (mut mailbox, unread) = start();
        let send = |event| mailbox.events.unbounded_send(event).unwrap();
        send(hello(false));
        send(MailEvent::Records {
            host: HOST,
            records: vec![posted(8, Some(2), Address::User, "caught up")],
        });
        send(MailEvent::Records {
            host: HOST,
            records: vec![posted(9, Some(2), Address::User, "and more")],
        });
        let logs = std::thread::spawn(move || unread.read()).join().unwrap();
        mailbox
            .events
            .unbounded_send(MailEvent::Closed { host: HOST })
            .unwrap();
        let (mut events, deliveries) = mailbox.read_in(logs);
        assert_eq!(
            deliveries.len(),
            1,
            "the hello was heard: the kept reply goes"
        );
        assert_eq!(
            text(&mailbox, 2).as_deref(),
            Some("a thread"),
            "from the copy"
        );
        assert_eq!(text(&mailbox, 9).as_deref(), Some("and more"));
        assert_eq!(mailbox.cursors.get(ENDPOINT), ChatSeq(9));
        assert!(
            matches!(events.try_recv(), Ok(MailEvent::Closed { .. })),
            "what came after is the window's"
        );
        mailbox.cache.flush();
        drop((mailbox, events));

        // The copy holds the catch-up; a hello that drops the copy drops
        // what the copy held, and the records after it are the log.
        let (mut mailbox, unread) = start();
        let send = |event| mailbox.events.unbounded_send(event).unwrap();
        send(hello(true));
        send(MailEvent::Records {
            host: HOST,
            records: vec![posted(1, None, Address::User, "another log")],
        });
        let logs = std::thread::spawn(move || unread.read()).join().unwrap();
        mailbox.read_in(logs);
        assert_eq!(text(&mailbox, 1).as_deref(), Some("another log"));
        assert_eq!(text(&mailbox, 9), None, "the dropped copy");
        mailbox.cache.flush();
        drop(mailbox);
        let (mailbox, _) = Mailbox::open(rho_db::client::open(dir.path()).unwrap()).unwrap();
        assert_eq!(text(&mailbox, 1).as_deref(), Some("another log"));
        assert_eq!(text(&mailbox, 9), None);
    }

    /// A first call on a long history makes its threads' claims on
    /// several cores: each thread's claim is the one it makes afresh, its
    /// own marks read, whichever core made it.
    #[test]
    fn a_long_history_is_claimed_on_every_core_as_afresh() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let threads = 3 * CLAIMS_RUN as u64;
        let records = (0..threads)
            .flat_map(|n| {
                let thread = 10 + 3 * n;
                [
                    posted(thread, None, Address::User, &format!("thread {n}")),
                    tagged(thread + 1, thread, &["rho"]),
                    posted(thread + 2, Some(thread), Address::Agent(agent()), "may I?"),
                ]
            })
            .collect();
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records,
        });
        // Every third thread is done, so the claims differ thread by thread.
        let mut marks = Marks::default();
        for claim in claimed_afresh(&mailbox, &Marks::default())
            .into_iter()
            .step_by(3)
        {
            let at = marks.next_at(&jiff::Zoned::now());
            marks.apply([rho_dealer::facts::Entry {
                device: rho_dealer::facts::Device([0; 16]),
                at,
                fact: rho_dealer::facts::Fact::Settled {
                    node: claim.address,
                    seen: claim.seen,
                },
            }]);
        }
        let claims = mailbox.claims(&marks);
        let afresh: Vec<Arc<Claim>> = claimed_afresh(&mailbox, &marks)
            .into_iter()
            .map(Arc::new)
            .collect();
        assert_eq!(
            claims.len(),
            2 * CLAIMS_RUN,
            "a claim for each thread not done"
        );
        assert_eq!(claims, afresh);
        assert!(claims.iter().all(|claim| claim.labels == ["rho"]));
    }

    /// An agent's ask in the thread is a claim, carrying the thread's
    /// labels; the user's reply, still in the outbox, settles it through
    /// what they had in view, and a reply that saw nothing settles
    /// nothing.
    #[test]
    fn a_queued_reply_settles_the_thread_it_answers() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let clock = ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(4)),
        };
        mailbox.heard(MailEvent::Records {
            host: HOST,
            records: vec![
                posted(4, None, Address::User, "Flaky clock test"),
                tagged(5, 4, &["rho"]),
                record(
                    6,
                    ChatEvent::Joined {
                        thread: clock.message,
                        agent: agent(),
                    },
                ),
                posted(
                    7,
                    Some(4),
                    Address::Agent(agent()),
                    "may I use a second clock?",
                ),
            ],
        });
        let marks = Marks::default();
        let claims = mailbox.claims(&marks);
        assert_eq!(claims.len(), 1, "{claims:?}");
        assert_eq!(claims[0].title, "Flaky clock test");
        assert_eq!(claims[0].labels, ["rho"]);
        let seen = claims[0].seen;

        mailbox.reply(
            clock,
            Vec::new(),
            "without reading".into(),
            None,
            Written::Draft,
        );
        assert_eq!(mailbox.claims(&marks).len(), 1, "it saw nothing");
        mailbox.reply(clock, Vec::new(), "yes".into(), Some(seen), Written::Draft);
        assert_eq!(mailbox.claims(&marks), [], "the reply answers the ask");
    }

    /// The claims the mail thread makes with a snapshot of the marks are
    /// the window's, once it makes again what moved since: a thread
    /// settled after the snapshot, and a reply still in the outbox.
    /// Settled before the snapshot: 10; after it: 12; replied: 14; still
    /// asking: 20.
    #[test]
    fn the_claims_made_with_the_mail_are_the_windows_once_it_makes_what_moved() {
        let dir = tempfile::tempdir().unwrap();
        let thread = |seq| ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(seq)),
        };
        let claims = {
            let mut mailbox = attached(dir.path());
            mailbox.heard(MailEvent::Records {
                host: HOST,
                records: vec![
                    posted(10, None, Address::User, "settled before"),
                    posted(11, Some(10), Address::Agent(agent()), "may I?"),
                    posted(12, None, Address::User, "settled after"),
                    posted(13, Some(12), Address::Agent(agent()), "may I?"),
                    posted(14, None, Address::User, "replied"),
                    posted(15, Some(14), Address::Agent(agent()), "may I?"),
                    posted(20, None, Address::User, "loose"),
                    posted(21, Some(20), Address::Agent(agent()), "may I?"),
                    tagged(22, 20, &["rho"]),
                ],
            });
            let claims: HashMap<rho_dealer::Address, Claim> =
                claimed_afresh(&mailbox, &Marks::default())
                    .into_iter()
                    .map(|claim| (claim.address.clone(), claim))
                    .collect();
            assert_eq!(claims.len(), 4, "{claims:?}");
            let replied = claims[&thread(14).address()].seen;
            mailbox.reply(
                thread(14),
                Vec::new(),
                "yes".into(),
                Some(replied),
                Written::Draft,
            );
            mailbox.cache.flush();
            claims
        };
        let mut marks = Marks::default();
        let settle = |marks: &mut Marks, seq| {
            let claim = &claims[&thread(seq).address()];
            let at = marks.next_at(&jiff::Zoned::now());
            marks.apply([rho_dealer::facts::Entry {
                device: rho_dealer::facts::Device([0; 16]),
                at,
                fact: rho_dealer::facts::Fact::Settled {
                    node: claim.address.clone(),
                    seen: claim.seen,
                },
            }]);
        };
        settle(&mut marks, 10);
        let snapshot = marks.snapshot();
        let copied = marks.revision();
        settle(&mut marks, 12);

        let (mut mailbox, unread) =
            Mailbox::start(rho_db::client::open(dir.path()).unwrap()).unwrap();
        mailbox.streams(HOST, "lab", None, &Link::detached());
        mailbox
            .events
            .unbounded_send(MailEvent::Hello {
                host: HOST,
                endpoint: ENDPOINT,
                head: ChatSeq(22),
                fresh: false,
                runtimes: RuntimeCatalogue::host(),
            })
            .unwrap();
        let logs = std::thread::spawn(move || {
            let mut logs = unread.read();
            logs.claim(&snapshot);
            logs
        })
        .join()
        .unwrap();
        mailbox.read_in(logs);
        assert_eq!(
            mailbox.claimed.borrow().marks,
            Some(copied),
            "made as of the marks copied, so only what moved since is made again"
        );
        let claims = mailbox.claims(&marks);
        assert_eq!(
            claims
                .iter()
                .map(|claim| (claim.title.as_str(), claim.labels.clone()))
                .collect::<Vec<_>>(),
            [("loose", vec!["rho".to_owned()])]
        );
        let afresh: Vec<Arc<Claim>> = claimed_afresh(&mailbox, &marks)
            .into_iter()
            .map(Arc::new)
            .collect();
        assert_eq!(claims, afresh);
    }

    /// Claims as [`Mailbox::claims`] makes them, made afresh every time.
    fn claimed_afresh(mailbox: &Mailbox, marks: &Marks) -> Vec<Claim> {
        let hosts = mailbox.hosts();
        let names = LabelNames::new(
            hosts
                .iter()
                .filter_map(|(endpoint, _)| Some((*endpoint, mailbox.chat(*endpoint)?))),
        );
        let mut claims = Vec::new();
        for (endpoint, name) in &hosts {
            let Some(chat) = mailbox.chat(*endpoint) else {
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
                mailbox.outbox.settlements(*endpoint),
            ));
        }
        claims.extend(cards::outside_claims(hosts.iter().filter_map(
            |(endpoint, name)| Some((*endpoint, mailbox.chat(*endpoint)?, name.as_str())),
        )));
        claims
    }

    /// A claim kept from the last rank is made again once its thread's
    /// mail, the user's marks on it or how its labels read move: each
    /// claim after each move is the one made afresh.
    #[test]
    fn a_kept_claim_follows_its_mail_its_marks_and_its_labels() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = attached(dir.path());
        let clock = MessageId(ChatSeq(4));
        let other = MessageId(ChatSeq(6));
        let tell = |mailbox: &mut Mailbox, records| {
            mailbox.heard(MailEvent::Records {
                host: HOST,
                records,
            });
        };
        tell(
            &mut mailbox,
            vec![
                posted(4, None, Address::User, "Flaky clock test"),
                posted(
                    5,
                    Some(4),
                    Address::Agent(agent()),
                    "may I use a second clock?",
                ),
                posted(6, None, Address::User, "Another"),
                posted(7, Some(6), Address::Agent(agent()), "and here?"),
                tagged(8, 4, &["rho"]),
                tagged(9, 6, &["rho"]),
            ],
        );
        let mut marks = Marks::default();
        let check = |mailbox: &Mailbox, marks: &Marks, what: &str| {
            let claims = mailbox.claims(marks);
            let afresh: Vec<Arc<Claim>> = claimed_afresh(mailbox, marks)
                .into_iter()
                .map(Arc::new)
                .collect();
            assert_eq!(claims, afresh, "{what}");
            claims
        };
        let first = check(&mailbox, &marks, "first");
        assert_eq!(first.len(), 2, "{first:?}");

        // A newer ask in one thread: its card moves on, the other stays.
        tell(
            &mut mailbox,
            vec![posted(10, Some(4), Address::Agent(agent()), "or a third?")],
        );
        let asked = check(&mailbox, &marks, "a newer ask");
        assert_ne!(asked[0].cursor, first[0].cursor);
        assert_eq!(asked[1], first[1]);

        // Done on it: the card goes.
        let at = marks.next_at(&jiff::Zoned::now());
        marks.apply([rho_dealer::facts::Entry {
            device: rho_dealer::facts::Device([0; 16]),
            at,
            fact: rho_dealer::facts::Fact::Settled {
                node: ThreadId {
                    host: ENDPOINT,
                    message: clock,
                }
                .address(),
                seen: asked[0].seen,
            },
        }]);
        let done = check(&mailbox, &marks, "done");
        assert_eq!(done.len(), 1, "{done:?}");
        // Another ledger, one with no done in it: every thread is read
        // against it, and the card is back.
        let ledger = check(&mailbox, &Marks::default(), "another ledger");
        assert_eq!(ledger.len(), 2, "{ledger:?}");
        check(&mailbox, &marks, "the ledger again");

        // The label is renamed: the record names no thread, and the card
        // says the new name.
        tell(
            &mut mailbox,
            vec![record(
                11,
                ChatEvent::LabelRenamed {
                    from: label("rho"),
                    to: label("tide"),
                },
            )],
        );
        let renamed = check(&mailbox, &marks, "renamed");
        assert_eq!(renamed[0].labels, ["tide"], "{renamed:?}");
        assert_eq!(
            renamed[0].address,
            ThreadId {
                host: ENDPOINT,
                message: other
            }
            .address()
        );
        // The claim says when the user last wrote; the ranking weighs it
        // at its own time.
        assert!(renamed[0].spoke.is_some(), "{renamed:?}");

        // Nothing moved: the very same claim.
        let again = check(&mailbox, &marks, "nothing moved");
        assert!(Arc::ptr_eq(&again[0], &renamed[0]));

        // Another host has a `tide` now: nothing moved on this host, and
        // its card says whose `tide` it is.
        let boxed = attach_box(&mut mailbox);
        mailbox.heard(MailEvent::Records {
            host: HostId(1),
            records: vec![labelled(5, "tide")],
        });
        let shared = check(&mailbox, &marks, "a name two hosts have");
        let on_lab = |claims: &[Arc<Claim>]| {
            claims
                .iter()
                .find(|claim| ThreadId::from_address(&claim.address).unwrap().host == ENDPOINT)
                .cloned()
                .unwrap()
        };
        assert_eq!(on_lab(&shared).labels, ["tide@lab"]);
        assert_ne!(boxed, ENDPOINT);

        // An ask under the agent's message in 6 is a tangent there: its
        // card carries its thread's labels.
        tell(
            &mut mailbox,
            vec![posted(20, Some(7), Address::Agent(agent()), "tangent ask?")],
        );
        let at = |claims: &[Arc<Claim>], message: u64| {
            let address = ThreadId {
                host: ENDPOINT,
                message: MessageId(ChatSeq(message)),
            }
            .address();
            claims
                .iter()
                .find(|claim| claim.address == address)
                .cloned()
        };
        let tangent = check(&mailbox, &marks, "a tangent");
        assert_eq!(at(&tangent, 7).unwrap().labels, ["tide@lab"]);

        // A reply not yet logged answers the ask in the tangent; the
        // thread's card stays as it was.
        let seen = at(&tangent, 7).unwrap().seen;
        mailbox.reply(
            ThreadId {
                host: ENDPOINT,
                message: MessageId(ChatSeq(7)),
            },
            Vec::new(),
            "yes".into(),
            Some(seen),
            Written::Draft,
        );
        let replied = check(&mailbox, &marks, "a reply in the outbox");
        assert!(at(&replied, 7).is_none(), "{replied:?}");
        assert!(Arc::ptr_eq(
            &at(&replied, 6).unwrap(),
            &at(&tangent, 6).unwrap()
        ));
    }
}
