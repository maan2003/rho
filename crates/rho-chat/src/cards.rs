//! A thread with pinging mail the user has not read is a card. Done or a
//! reply reads the thread through the newest mail in view: what came
//! before is settled, and only a newer message or edit deals it again.
//! A stop remains after its agent moves on, and no addressed result fades
//! unread. Marks still belong to the user.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Bound;

use jiff::Timestamp;
use rho_agent_types::{
    Address as Party, AgentId, ChatSeq, EndpointId, Message, MessageId, MessageVersion, UnixMs,
};
use rho_agents_client::charts::EmptyAllowance;
use rho_dealer::curve::{self, Curve};
use rho_dealer::facts::{Facts, Seen};
use rho_dealer::rank::CardKind;
use rho_dealer::{Addressed, Claim, Marks};

use crate::fold::{Asks, HostChat, replied_through};
use crate::names::LabelNames;
use crate::{AgentRef, ThreadId};

impl Addressed for ThreadId {
    const KIND: &'static str = Self::KIND;

    fn rest(&self) -> String {
        self.key()
    }

    fn from_rest(rest: &str) -> Option<Self> {
        Self::parse(rest)
    }
}

impl Addressed for AgentRef {
    const KIND: &'static str = "agent";

    fn rest(&self) -> String {
        self.0.encoded()
    }

    fn from_rest(rest: &str) -> Option<Self> {
        AgentId::from_encoded(rest).ok().map(Self)
    }
}

/// One host's chat as the dealer reads it.
pub struct Host<'a> {
    pub endpoint: EndpointId,
    pub chat: &'a HostChat,
    /// The device's name for the host, which a label another host has
    /// too is shown with (`rho@lab`).
    pub name: &'a str,
    /// Which hosts have a label of each name.
    pub names: &'a LabelNames,
}

pub(crate) fn unix(ms: u64) -> Timestamp {
    Timestamp::from_millisecond(ms as i64).expect("a message's time")
}

/// Every thread on the host that wants the user, as a claim each.
/// `local_answers` are this device's replies the host has not logged yet:
/// each settles its thread as a logged one does.
pub fn claims(
    host: &Host<'_>,
    marks: &Marks,
    local_answers: impl IntoIterator<Item = MessageVersion>,
) -> Vec<Claim> {
    let chat = host.chat;
    let replied = local_replied(chat, local_answers);
    let mut labels = Labels::default();
    let mut claims = Vec::new();
    for thread in chat.messages().map(|message| message.id) {
        if !is_head(chat, thread) {
            continue;
        }
        let address = ThreadId {
            host: host.endpoint,
            message: thread,
        }
        .address();
        let facts = marks.get(&address).facts();
        let replied = replied.get(&thread).copied();
        let Some(mut claim) = thread_claim(chat, thread, address, facts, replied) else {
            continue;
        };
        claim.labels = labels.of(host, thread);
        claims.push(claim);
    }
    claims
}

/// What stops agents from outside their work, as one notice the deal
/// hands the user for it: not a stop in each of their threads
/// (`agents.system-cause stops stay out of thread messages`). A model's or
/// an account's is one across every host; a host's restart is one for
/// the host.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Outside {
    /// A Claude account's allowance ran empty; switching it, or its reset,
    /// lets the agents go on.
    Allowance(EmptyAllowance),
    /// A model refuses or has not answered for long: a cause the user
    /// mends once for every thread it holds.
    Cause(ModelCause),
    /// A host came back up without the turns its agents had in hand: the
    /// user resumes them all at once.
    Restart(HostRestart),
}

impl Outside {
    fn of(host: EndpointId, work: rho_agent_types::ThreadWork) -> Option<(Self, UnixMs)> {
        match work {
            rho_agent_types::ThreadWork::AllowanceEmpty { account, since } => {
                Some((Self::Allowance(EmptyAllowance { account }), since))
            }
            rho_agent_types::ThreadWork::Stuck {
                provider,
                trouble,
                since,
            } if trouble.escalates() => {
                Some((Self::Cause(ModelCause { provider, trouble }), since))
            }
            rho_agent_types::ThreadWork::Interrupted { since } => {
                Some((Self::Restart(HostRestart { host }), since))
            }
            _ => None,
        }
    }

    fn address(&self) -> rho_dealer::Address {
        match self {
            Self::Allowance(notice) => notice.address(),
            Self::Cause(cause) => cause.address(),
            Self::Restart(restart) => restart.address(),
        }
    }

    /// Its card's title, with how many `threads` it holds up and the
    /// names of the `hosts` they are on.
    fn title(&self, threads: usize, hosts: &[&str]) -> String {
        let wait = match threads {
            1 => "1 thread waits".to_owned(),
            threads => format!("{threads} threads wait"),
        };
        match self {
            Self::Allowance(notice) => format!("{} · {wait}", notice.title()),
            Self::Cause(cause) => format!("{} · {wait}", cause.title()),
            // One host's: `hosts` is its name.
            Self::Restart(_) => HostRestart::title(&hosts.join(", "), threads),
        }
    }

    /// What its card says before its title: the hosts of the threads it
    /// holds up, unless the title names its host.
    fn context(&self, hosts: &[&str]) -> String {
        match self {
            Self::Restart(_) => String::new(),
            _ => hosts.join(", "),
        }
    }
}

/// A model trouble that holds agents up past retrying as an address,
/// `stuck:<provider>/<trouble>`, as `stuck:gpt/key`: the one card for it
/// across every host, which opens the threads it holds.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModelCause {
    /// Whose model, as the window names it: `gpt`, `gemini`, `claude`.
    pub provider: String,
    pub trouble: rho_agent_types::ModelTrouble,
}

impl Addressed for ModelCause {
    const KIND: &'static str = "stuck";

    fn rest(&self) -> String {
        format!("{}/{}", self.provider, self.trouble.slug())
    }

    fn from_rest(rest: &str) -> Option<Self> {
        let (provider, trouble) = rest.split_once('/')?;
        (!provider.is_empty()).then_some(())?;
        Some(Self {
            provider: provider.to_owned(),
            trouble: rho_agent_types::ModelTrouble::from_slug(trouble)?,
        })
    }
}

impl ModelCause {
    /// `gpt key refused`.
    pub fn title(&self) -> String {
        format!("{} {}", self.provider, self.trouble.words())
    }

    /// Whether `work` is a thread this cause holds up.
    pub fn holds(&self, work: &rho_agent_types::ThreadWork) -> bool {
        matches!(work, rho_agent_types::ThreadWork::Stuck { provider, trouble, .. }
            if *provider == self.provider && *trouble == self.trouble)
    }
}

/// A host that came back up without the turns its agents had in hand, as
/// an address, `restart:<endpoint>`: the one card for it however many
/// threads it interrupted, as `lab restarted · 3 turns interrupted`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HostRestart {
    pub host: EndpointId,
}

impl Addressed for HostRestart {
    const KIND: &'static str = "restart";

    fn rest(&self) -> String {
        self.host.to_string()
    }

    fn from_rest(rest: &str) -> Option<Self> {
        Some(Self {
            host: rest.parse().ok()?,
        })
    }
}

impl HostRestart {
    /// `lab restarted · 3 turns interrupted`, for `threads` threads
    /// interrupted on the host the device calls `name`.
    pub fn title(name: &str, threads: usize) -> String {
        match threads {
            1 => format!("{name} restarted · 1 turn interrupted"),
            threads => format!("{name} restarted · {threads} turns interrupted"),
        }
    }
}

/// A `needs you` card for each cause from outside their work that holds
/// agents up, saying how many threads wait, as `claude/work allowance
/// empty · 14 threads wait`, `gpt key refused · 5 threads wait` or `lab
/// restarted · 3 turns interrupted`. A Claude account's empty allowance
/// opens the usage chart on the account's row ([`EmptyAllowance`]); it
/// goes once no agent waits on the account, as the user switched every
/// host on it or its allowance reset. A model's trouble ([`ModelCause`])
/// opens the threads it holds; a model that may answer any moment is no
/// card, only `stuck` where its threads are. A host's restart
/// ([`HostRestart`]) opens the threads it interrupted, and goes once an
/// agent in each works again or the user stopped it. While a cause holds
/// up a thread the user wrote in within the hour it is live, as that
/// thread would be. It arrives once, as the cause first held a thread:
/// another thread held up by it is no new arrival, so it chimes once for
/// the cause, not once a thread.
pub fn outside_claims<'a>(
    hosts: impl IntoIterator<Item = (EndpointId, &'a HostChat, &'a str)>,
) -> Vec<Claim> {
    /// What waits on one cause.
    struct Held<'a> {
        threads: usize,
        since: UnixMs,
        spoke: Option<UnixMs>,
        hosts: Vec<&'a str>,
    }
    let mut causes: BTreeMap<Outside, Held<'a>> = BTreeMap::new();
    for (endpoint, chat, name) in hosts {
        for (thread, work) in chat.works() {
            let Some((cause, since)) = Outside::of(endpoint, work) else {
                continue;
            };
            let held = causes.entry(cause).or_insert(Held {
                threads: 0,
                since,
                spoke: None,
                hosts: Vec::new(),
            });
            held.threads += 1;
            held.since = held.since.min(since);
            let spoke = ThreadMail::of(chat, thread)
                .user_wrote()
                .map(|wrote| wrote.at);
            held.spoke = held.spoke.max(spoke);
            if !held.hosts.contains(&name) {
                held.hosts.push(name);
            }
        }
    }
    causes
        .into_iter()
        .map(|(cause, held)| {
            let curve = Curve::Waiting {
                head_start: curve::AGENT_BLOCKED_HEAD_START,
                since: unix(held.since.0),
            };
            let address = cause.address();
            let mut claim = Claim::new(
                address.clone(),
                curve,
                CardKind::NeedsYou,
                format!("{address}/{}", held.threads),
            );
            claim.title = cause.title(held.threads, &held.hosts);
            claim.context = cause.context(&held.hosts);
            claim.spoke = held.spoke.map(|spoke| unix(spoke.0));
            claim
        })
        .collect()
}

/// Every thread that can hold a card ([`is_head`]), found without
/// looking at every message: each thread, and each message with mail
/// under it, a tangent, outside the container of agent mail.
pub(crate) fn heads(chat: &HostChat) -> BTreeSet<MessageId> {
    let mut heads: BTreeSet<MessageId> = chat.threads().collect();
    heads.extend(
        chat.parents()
            .filter(|parent| !chat.agent_only(chat.root_of(*parent))),
    );
    heads
}

/// Whether `id` is a thread that can hold a card: a thread
/// ([`HostChat::is_thread`]), or a tangent, a message with mail under it,
/// in one. What hangs in the container of agent mail is no one's card.
pub(crate) fn is_head(chat: &HostChat, id: MessageId) -> bool {
    let Some(message) = chat.message(id) else {
        return false;
    };
    match message.parent {
        None => chat.is_thread(id),
        Some(_) => !chat.children(Some(id)).is_empty() && !chat.agent_only(chat.root_of(id)),
    }
}

/// How far this device's replies the host has not logged yet read each
/// thread.
pub(crate) fn local_replied(
    chat: &HostChat,
    local_answers: impl IntoIterator<Item = MessageVersion>,
) -> HashMap<MessageId, ChatSeq> {
    let mut replied = HashMap::new();
    for answer in local_answers {
        let through = replied
            .entry(chat.subthread_of(answer.message))
            .or_insert(answer.version);
        *through = (*through).max(answer.version);
    }
    replied
}

/// Each root's labels as the window shows them, said once a rank.
#[derive(Default)]
struct Labels(HashMap<MessageId, Vec<String>>);

impl Labels {
    fn of(&mut self, host: &Host<'_>, thread: MessageId) -> Vec<String> {
        let root = host.chat.root_of(thread);
        self.0
            .entry(root)
            .or_insert_with(|| labels(host, root))
            .clone()
    }
}

/// The claim of `thread`, at `address`, if it has mail the user has not
/// read: from the thread's own mail ([`HostChat::touched`] moves when it
/// does), the user's `facts` on it and how far `replied` reads it.
pub(crate) fn thread_claim(
    chat: &HostChat,
    thread: MessageId,
    address: rho_dealer::Address,
    facts: Facts<'_>,
    replied: Option<ChatSeq>,
) -> Option<Claim> {
    let mail = ThreadMail::of(chat, thread);
    let replied = mail.replied().max(replied);
    let user_wrote = mail.user_wrote();
    let seen = SeenMail::new(facts, replied);
    let waiting_since = |message: &Message| message.ping_since(seen.through(message.id));
    let ends = mail.unseen_ends(&seen);
    // The card waits from the oldest mail not yet read.
    let Some((oldest, newest)) = ends else {
        return reminder_claim(chat, thread, address.clone(), facts, user_wrote);
    };
    let reason = match oldest.from {
        Party::System { stop, .. } => CardKind::Stop(stop.word()),
        Party::StartFailed => CardKind::Stop("failed"),
        _ => CardKind::Waits,
    };
    let since = unix(waiting_since(oldest).1.0);
    let curve = Curve::Waiting {
        head_start: curve::AGENT_BLOCKED_HEAD_START,
        since,
    };
    // The cursor locates the oldest unread mail and notices new pings,
    // not edits of a ping the user hasn't settled yet.
    let cursor = format!("{}/{}", oldest.id.0.0, newest.0.0);
    let mut claim = Claim::new(address, curve, reason, cursor);
    // A live card deals and chimes by its newest unread mail.
    claim.latest = unix(newest.1.0).max(since);
    // Done or a reply reads the thread through its newest mail in
    // view, so every ping in it now is settled at once.
    claim.seen = Seen::Topic(mail.newest_version().expect("the thread has unread mail").0);
    claim.title = chat.name(thread).unwrap_or_default();
    claim.hangs_in = chat.tangent_of(thread);
    claim.spoke = user_wrote.map(|wrote| unix(wrote.at.0));
    Some(claim)
}

/// The card a quiet thread the user snoozed comes to as the snooze ends
/// (`deal.Verdict.snooze`: it schedules a quiet thread to deal then,
/// [`Facts::reminder`]): it waits from then until done, a mute or the
/// user's own words in it after then. There is nothing unread to read
/// through, so done reads nothing.
fn reminder_claim(
    chat: &HostChat,
    thread: MessageId,
    address: rho_dealer::Address,
    facts: Facts<'_>,
    user_wrote: Option<&Message>,
) -> Option<Claim> {
    let snooze = facts.reminder()?;
    if user_wrote.is_some_and(|wrote| unix(wrote.at.0) >= snooze.until) {
        return None;
    }
    let curve = Curve::Waiting {
        head_start: curve::AGENT_BLOCKED_HEAD_START,
        since: snooze.until,
    };
    let mut claim = Claim::new(address, curve, CardKind::Waits, "snoozed");
    claim.title = chat.name(thread).unwrap_or_default();
    claim.hangs_in = chat.tangent_of(thread);
    claim.spoke = user_wrote.map(|wrote| unix(wrote.at.0));
    Some(claim)
}

/// The mail of a thread that asks of the user: itself, when it is a
/// thread of its own, a root, and what hangs right under it.
struct ThreadMail<'a> {
    chat: &'a HostChat,
    own: Option<&'a Message>,
    under: Option<&'a Asks>,
}

impl<'a> ThreadMail<'a> {
    fn of(chat: &'a HostChat, thread: MessageId) -> Self {
        ThreadMail {
            chat,
            own: (chat.subthread_of(thread) == thread)
                .then(|| chat.message(thread))
                .flatten(),
            under: chat.asks(thread),
        }
    }

    fn message(&self, id: &MessageId) -> &'a Message {
        self.chat
            .message(*id)
            .expect("the fold asks only of its mail")
    }

    /// Its mail that pings the user, in log order.
    fn mentions(&self) -> Vec<&'a Message> {
        let mut mentions: Vec<&Message> = self
            .under
            .into_iter()
            .flat_map(|asks| asks.pings.iter().map(|id| self.message(id)))
            .collect();
        if let Some(own) = self.own.filter(|own| own.pings_user()) {
            let at = mentions.partition_point(|mail| mail.id < own.id);
            mentions.insert(at, own);
        }
        mentions
    }

    /// The newest version of its mail that pings the user.
    fn newest_version(&self) -> Option<ChatSeq> {
        let own = self
            .own
            .filter(|own| own.pings_user())
            .map(|own| own.version().0);
        let under = self
            .under
            .and_then(|asks| asks.versions.last())
            .map(|(version, _)| *version);
        own.max(under)
    }

    /// The user's last post in it.
    fn user_wrote(&self) -> Option<&'a Message> {
        let own = self.own.filter(|own| own.from == Party::User);
        let under = self
            .under
            .and_then(|asks| asks.user.last())
            .map(|id| self.message(id));
        own.into_iter().chain(under).max_by_key(|mail| mail.id)
    }

    /// How far the user's posts in it read it.
    fn replied(&self) -> Option<ChatSeq> {
        let own = self
            .own
            .filter(|own| own.from == Party::User)
            .and_then(replied_through);
        let under = self
            .under
            .and_then(|asks| asks.replied.last())
            .map(|(replied, _)| *replied);
        own.max(under)
    }

    /// Its mail that pings the user and is not read, oldest waiting first.
    fn unseen(&self, seen: &SeenMail) -> Vec<&'a Message> {
        let mut unseen: Vec<&Message> = self
            .mentions()
            .into_iter()
            .filter(|mail| seen.unseen(mail))
            .collect();
        unseen.sort_by_key(|mail| seen.waiting_since(mail).0);
        unseen
    }

    /// The unread mail that has waited longest, and how long the newest
    /// has, without reading the rest: when nothing but how far the thread
    /// is read says what is, every ping posted after that is unread, and
    /// one posted before is only when it shows a later version.
    fn unseen_ends(&self, seen: &SeenMail) -> Option<(&'a Message, (ChatSeq, UnixMs))> {
        if !seen.exact.is_empty() {
            return ends(&self.unseen(seen), seen);
        }
        let mut candidates: Vec<&Message> = self
            .own
            .filter(|own| own.pings_user())
            .into_iter()
            .collect();
        if let Some(asks) = self.under {
            let after = match seen.through {
                Some(through) => (Bound::Excluded(MessageId(through)), Bound::Unbounded),
                None => (Bound::Unbounded, Bound::Unbounded),
            };
            let mut posted_after = asks.pings.range(after);
            candidates.extend(posted_after.next().map(|id| self.message(id)));
            candidates.extend(posted_after.next_back().map(|id| self.message(id)));
            if let Some(through) = seen.through {
                candidates.extend(
                    asks.revised
                        .range(..=MessageId(through))
                        .map(|id| self.message(id)),
                );
            }
        }
        let unseen: Vec<&Message> = candidates
            .into_iter()
            .filter(|mail| seen.unseen(mail))
            .collect();
        let oldest = unseen
            .iter()
            .copied()
            .min_by_key(|mail| seen.waiting_since(mail).0)?;
        let newest = unseen.iter().map(|mail| seen.waiting_since(mail)).max()?;
        Some((oldest, newest))
    }
}

/// The first of `unseen`, oldest waiting first, and where and since when
/// the newest has waited.
fn ends<'a>(unseen: &[&'a Message], seen: &SeenMail) -> Option<(&'a Message, (ChatSeq, UnixMs))> {
    let oldest = *unseen.first()?;
    let newest = unseen.iter().map(|mail| seen.waiting_since(mail)).max()?;
    Some((oldest, newest))
}

/// What a reply on a card tells the host it answers: the newest ping the
/// user could see in the thread, and how far they read, which settles
/// every ping in the thread at or before it.
pub fn answered(chat: &HostChat, thread: MessageId, seen: Seen) -> Option<MessageVersion> {
    let Seen::Topic(through) = seen else {
        return None;
    };
    let through = ChatSeq(through);
    chat.reading_order(thread)
        .filter(|mail| chat.subthread_of(mail.id) == thread)
        .filter(|mail| mail.pings_user() && mail.version().0 <= through)
        .max_by_key(|mail| mail.version().0)
        .map(|mail| MessageVersion {
            message: mail.id,
            version: through,
        })
}

/// The labels `thread` carries, its root's, as the window shows them
/// without their colons: `rho`, or `rho@lab` while another host has a
/// `rho` too ([`LabelNames::display`]).
pub fn labels(host: &Host<'_>, thread: MessageId) -> Vec<String> {
    host.chat
        .labels_of(thread)
        .iter()
        .map(|label| host.names.display(host.name, label))
        .collect()
}

/// How much of a thread is read: how far done and the user's replies
/// read it, and the verdicts older builds said on one mail each.
#[derive(Debug)]
struct SeenMail {
    through: Option<ChatSeq>,
    exact: BTreeMap<MessageId, ChatSeq>,
}

impl SeenMail {
    fn new(facts: Facts<'_>, replied: Option<ChatSeq>) -> Self {
        let mut exact = BTreeMap::new();
        for (message, version) in facts.seen_mail() {
            let through = exact
                .entry(MessageId(ChatSeq(message)))
                .or_insert(ChatSeq(version));
            *through = (*through).max(ChatSeq(version));
        }
        Self {
            through: facts.seen_topic().map(ChatSeq).max(replied),
            exact,
        }
    }

    fn through(&self, mail: MessageId) -> Option<ChatSeq> {
        self.through.max(self.exact.get(&mail).copied())
    }

    /// Whether `mail`'s version is not read.
    fn unseen(&self, mail: &Message) -> bool {
        self.through(mail.id)
            .is_none_or(|version| mail.version().0 > version)
    }

    /// Where and when `mail` began to wait ([`Message::ping_since`]).
    fn waiting_since(&self, mail: &Message) -> (ChatSeq, rho_agent_types::UnixMs) {
        mail.ping_since(self.through(mail.id))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use jiff::{SignedDuration, Zoned};
    use rho_agent_types::{
        AgentIdDomain, ChatEvent, ChatRecord, ContentPart, LabelBinding, LabelName, Stop,
        ThreadWork, UnixMs, Voice,
    };
    use rho_dealer::curve::*;
    use rho_dealer::facts::{Device, Dwell, Entry, EntryId, Fact};
    use rho_dealer::rank::{Card, Hand, Sources};
    use rho_dealer::{Address, Until, rank};

    use super::*;

    /// One host's chat, the user's facts and a clock to move.
    struct World {
        chat: HostChat,
        seq: u64,
        made: u64,
        /// The one agent each thread was started with.
        agents: HashMap<MessageId, AgentId>,
        marks: Marks,
        now: Zoned,
        /// The logs of the window's other hosts, which only name labels.
        others: Vec<HostChat>,
    }

    fn mins(n: i64) -> SignedDuration {
        SignedDuration::from_mins(n)
    }

    fn hours(n: i64) -> SignedDuration {
        SignedDuration::from_hours(n)
    }

    fn world() -> World {
        World {
            chat: HostChat::default(),
            seq: 0,
            made: 0,
            agents: HashMap::new(),
            marks: Marks::default(),
            others: Vec::new(),
            now: "2026-11-23T09:00:00Z"
                .parse::<Timestamp>()
                .unwrap()
                .to_zoned(jiff::tz::TimeZone::UTC),
        }
    }

    impl World {
        fn pass(&mut self, by: SignedDuration) {
            self.now = self.now.checked_add(by).unwrap();
        }

        fn ms(&self) -> u64 {
            self.now.timestamp().as_millisecond() as u64
        }

        fn record(&mut self, event: ChatEvent) -> MessageId {
            self.seq += 1;
            self.chat.tell(&ChatRecord {
                seq: ChatSeq(self.seq),
                at: UnixMs(self.ms()),
                event,
            });
            MessageId(ChatSeq(self.seq))
        }

        fn post(
            &mut self,
            parent: Option<MessageId>,
            from: Party,
            voice: Voice,
            text: &str,
        ) -> MessageId {
            self.record(ChatEvent::Posted {
                parent,
                retry_of: None,
                thread_reply: None,
                from,
                voice,
                content: vec![ContentPart::Text { text: text.into() }],
            })
        }

        /// A thread the user started with an agent, which joined it. With a
        /// parent, an agent that agent made, briefed in the parent.
        fn agent_under(&mut self, name: &str, parent: Option<MessageId>) -> MessageId {
            self.made += 1;
            let agent = AgentId::from_counter(self.made, &AgentIdDomain(0)).unwrap();
            // An agent briefs the agent it made; the user starts a thread.
            let (from, voice) = match parent {
                Some(parent) => (Party::Agent(self.agents[&parent]), Voice::ToAgent(agent)),
                None => (Party::User, Voice::Message),
            };
            let thread = self.post(parent, from, voice, name);
            self.record(ChatEvent::Joined { thread, agent });
            self.agents.insert(thread, agent);
            thread
        }

        /// A thread started two hours ago: the user's own words that start
        /// it are out of the recency window, so a case measures only what
        /// it does.
        fn agent(&mut self, name: &str) -> MessageId {
            let thread = self.agent_under(name, None);
            self.pass(hours(2));
            thread
        }

        fn address(&self, thread: MessageId) -> Address {
            ThreadId {
                host: EndpointId([0; 32]),
                message: thread,
            }
            .address()
        }

        /// The thread's agent writes to the user, in the thread or under
        /// `reply`: a message, or a flash without `ping`.
        fn sends_under(
            &mut self,
            thread: MessageId,
            reply: Option<MessageId>,
            ping: bool,
        ) -> MessageId {
            let from = Party::Agent(self.agents[&thread]);
            self.post(
                Some(reply.unwrap_or(thread)),
                from,
                if ping { Voice::Message } else { Voice::Flash },
                "update",
            )
        }

        fn sends(&mut self, thread: MessageId, ping: bool) -> MessageId {
            self.sends_under(thread, None, ping)
        }

        fn finishes(&mut self, thread: MessageId) -> MessageId {
            self.sends(thread, true)
        }

        fn asks(&mut self, thread: MessageId) -> MessageId {
            self.sends(thread, true)
        }

        /// Says what it is doing in a flash.
        fn works(&mut self, thread: MessageId) {
            let from = Party::Agent(self.agents[&thread]);
            self.post(Some(thread), from, Voice::Flash, "working");
        }

        fn writes_to(&mut self, thread: MessageId) {
            self.post(Some(thread), Party::User, Voice::Message, "go on");
        }

        /// The user's reply from the card of `mail`.
        fn answers(&mut self, thread: MessageId, mail: MessageId) {
            let version = ChatSeq(self.seq + 1);
            self.record(ChatEvent::Posted {
                parent: Some(thread),
                retry_of: None,
                thread_reply: Some(rho_agent_types::ThreadReply {
                    settles: Some(MessageVersion {
                        message: mail,
                        version,
                    }),
                }),
                from: Party::User,
                voice: Voice::Message,
                content: vec![ContentPart::Text {
                    text: "answer".into(),
                }],
            });
        }

        fn tell(&mut self, fact: Fact) -> EntryId {
            let at = self.marks.next_at(&self.now);
            self.now = at.clone();
            let entry = Entry {
                device: Device([0; 16]),
                at,
                fact,
            };
            let id = entry.id();
            self.marks.apply([entry]);
            id
        }

        fn newest(&self, thread: MessageId) -> Seen {
            Seen::Topic(self.chat.newest_in(thread).map_or(0, |(seq, _)| seq.0))
        }

        /// Done on the card as the hand holds it, as the frame says it.
        fn done(&mut self, thread: MessageId) -> EntryId {
            let seen = self
                .deal()
                .cards
                .iter()
                .find(|card| *card.address() == self.address(thread))
                .map_or(Seen::Whole, |card| card.seen());
            self.done_through(thread, seen)
        }

        fn done_through(&mut self, thread: MessageId, seen: Seen) -> EntryId {
            self.tell(Fact::Settled {
                node: self.address(thread),
                seen,
            })
        }

        /// What an older build wrote for "marked read".
        fn reads(&mut self, thread: MessageId) {
            let seen = self.newest(thread);
            self.tell(Fact::Read {
                node: self.address(thread),
                seen,
            });
        }

        fn snooze(&mut self, thread: MessageId, until: SignedDuration) {
            self.tell(Fact::Snooze {
                node: self.address(thread),
                until: Until::In(until),
            });
        }

        /// `space-j` over the thread's card as the hand holds it.
        fn skip(&mut self, thread: MessageId, dwell: Dwell) -> EntryId {
            let address = self.address(thread);
            let card = self
                .deal()
                .cards
                .into_iter()
                .find(|card| *card.address() == address)
                .expect("only a card is skipped");
            self.tell(Fact::Skip {
                node: address,
                seen: card.seen(),
                dwell,
            })
        }

        fn mute(&mut self, thread: MessageId) {
            self.tell(Fact::Mute {
                node: self.address(thread),
            });
        }

        fn stop(&mut self, thread: MessageId, stop: Stop) -> MessageId {
            self.post(
                Some(thread),
                Party::System {
                    agent: self.agents[&thread],
                    stop,
                    since: UnixMs(self.ms()),
                },
                Voice::Message,
                "lost connection",
            )
        }

        fn deal(&self) -> Hand {
            self.deal_with([])
        }

        /// The hand with replies this device has queued and the host has
        /// not logged.
        fn deal_with(&self, local_answers: impl IntoIterator<Item = MessageVersion>) -> Hand {
            let names = LabelNames::new(
                std::iter::once((EndpointId([0; 32]), &self.chat)).chain(
                    (1..)
                        .zip(&self.others)
                        .map(|(n, chat)| (EndpointId([n; 32]), chat)),
                ),
            );
            let host = Host {
                endpoint: EndpointId([0; 32]),
                chat: &self.chat,
                name: "lab",
                names: &names,
            };
            let claims: Vec<_> = claims(&host, &self.marks, local_answers)
                .into_iter()
                .chain(outside_claims([(EndpointId([0; 32]), &self.chat, "lab")]))
                .map(std::sync::Arc::new)
                .collect();
            rank(
                &Sources {
                    claims: &claims,
                    saids: &rho_dealer::Saids::of(&self.marks),
                    away: &rho_dealer::Away::default(),
                },
                &self.now,
            )
        }

        /// The hand as lines of `heading · label`, top first.
        fn hand(&self) -> String {
            self.deal()
                .cards
                .iter()
                .map(|card| format!("{} · {}", card.heading(), card.label()))
                .collect::<Vec<_>>()
                .join("\n")
        }

        /// The mail a reply on the thread's card says it answers.
        fn answered(&self, thread: MessageId) -> Option<MessageId> {
            let address = self.address(thread);
            let card = self
                .deal()
                .cards
                .into_iter()
                .find(|card| *card.address() == address)?;
            Some(answered(&self.chat, thread, card.seen())?.message)
        }

        fn priority(&self, thread: MessageId) -> Option<f64> {
            let address = self.address(thread);
            self.deal()
                .cards
                .into_iter()
                .find(|card| *card.address() == address)
                .map(|card| card.priority)
        }
    }

    /// The oldest unread mail, which the card waits from.
    fn unread_from(card: &Card) -> MessageId {
        let (mail, _) = card.cursor().split_once('/').expect("a thread cursor");
        MessageId(ChatSeq(mail.parse().unwrap()))
    }

    /// An agent's words that start a thread are its card, as a user's
    /// thread's asks are; the container of agent mail is no one's card,
    /// whatever pings in it.
    #[test]
    fn an_agents_root_is_a_card_but_the_agent_mail_container_is_not() {
        let mut w = world();
        let agent = AgentId::from_counter(99, &AgentIdDomain(0)).unwrap();
        let container = w.post(None, Party::Agent(agent), Voice::ToAgent(agent), "");
        let inside = w.post(
            Some(container),
            Party::Agent(agent),
            Voice::Message,
            "in there",
        );
        w.post(Some(inside), Party::Agent(agent), Voice::Message, "deeper");
        let a = w.agent("a");
        let ask = w.asks(a);
        w.pass(mins(3));
        let root = w.post(None, Party::Agent(agent), Voice::Message, "root asks");
        assert!(w.chat.message(root).unwrap().pings_user());
        assert_eq!(w.hand(), "a · waits · 3m\nroot asks · waits · now");
        assert_eq!(unread_from(&w.deal().cards[0]), ask);
        assert_eq!(unread_from(&w.deal().cards[1]), root);
    }

    /// A reply reads the whole thread through how far it records the
    /// user saw, whichever mail it names; mail past that still deals.
    #[test]
    fn a16_a_reply_settles_the_thread_through_what_was_in_view() {
        let mut w = world();
        let thread = w.agent("Clock");
        let early = w.asks(thread);
        w.pass(mins(2));
        let later = w.asks(thread);
        let say = |w: &mut World, settles| {
            w.record(ChatEvent::Posted {
                parent: Some(thread),
                retry_of: None,
                thread_reply: Some(rho_agent_types::ThreadReply { settles }),
                from: Party::User,
                voice: Voice::Message,
                content: vec![ContentPart::Text {
                    text: "Try the second clock.".into(),
                }],
            });
        };
        say(&mut w, None);
        assert_eq!(
            w.hand(),
            "Clock · waits · 2m",
            "a reply that saw nothing waiting settles nothing"
        );
        say(
            &mut w,
            Some(MessageVersion {
                message: early,
                version: early.0,
            }),
        );
        assert_eq!(
            w.hand(),
            "Clock · waits · now",
            "the later ask was not in view, though the reply came after it"
        );
        assert_eq!(unread_from(&w.deal().cards[0]), later);
        w.pass(mins(1));
        let edit = w.record(ChatEvent::Revised {
            message: early,
            author: w.agents[&thread],
            content: vec![ContentPart::Text {
                text: "Use the monotonic clock instead?".into(),
            }],
        });
        assert_eq!(
            w.answered(thread),
            Some(early),
            "a reply answers the newest ping in view, the edit"
        );
        // Names the edited ask, and reads through the later one too.
        say(
            &mut w,
            Some(MessageVersion {
                message: early,
                version: edit.0,
            }),
        );
        assert_eq!(w.hand(), "");
        w.asks(thread);
        assert_eq!(w.hand(), "Clock · waits · now");
    }

    /// What a reply tells the host it answers: the newest ping in the
    /// thread at or before how far the card was read, never a ping on a
    /// tangent or one that came later.
    #[test]
    fn a_reply_answers_the_newest_ping_in_view() {
        let mut w = world();
        let a = w.agent("a");
        let first = w.asks(a);
        let second = w.asks(a);
        let progress = w.sends(a, false);
        let tangent = w.sends_under(a, Some(progress), true);
        let third = w.asks(a);
        let read = |through: MessageId| answered(&w.chat, a, Seen::Topic(through.0.0));
        let answer = |message: MessageId, through: MessageId| MessageVersion {
            message,
            version: through.0,
        };
        assert_eq!(read(first), Some(answer(first, first)));
        assert_eq!(read(tangent), Some(answer(second, tangent)));
        assert_eq!(read(third), Some(answer(third, third)));
        assert_eq!(read(MessageId(ChatSeq(0))), None);
        assert_eq!(answered(&w.chat, a, Seen::Whole), None);
        // The tangent is its own thread, with its own answer.
        assert_eq!(
            answered(&w.chat, progress, Seen::Topic(third.0.0)),
            Some(answer(tangent, third))
        );
    }

    /// A reply this device has queued settles the thread as the logged one
    /// will, through how far it saw: nothing comes back while it is on its
    /// way, and mail after it still deals.
    #[test]
    fn a_queued_reply_settles_the_thread_through_what_was_in_view() {
        let mut w = world();
        let a = w.agent("a");
        let first = w.asks(a);
        let second = w.stop(a, Stop::Failed);
        let saw = |message: MessageId, through: MessageId| MessageVersion {
            message,
            version: through.0,
        };
        assert_eq!(w.deal_with([saw(first, second)]).cards, []);
        assert_eq!(
            w.deal_with([saw(first, first)]).cards[0].kind(),
            CardKind::Stop("failed"),
            "the stop came after what the reply saw"
        );
        w.pass(mins(1));
        let third = w.asks(a);
        let hand = w.deal_with([saw(second, second)]);
        assert_eq!(hand.cards.len(), 1);
        assert_eq!(unread_from(&hand.cards[0]), third);
    }

    /// An older build's reply to one mail was written with the thread in
    /// view, so it reads the thread through itself.
    #[test]
    fn an_older_addressed_reply_reads_the_thread_through_itself() {
        let mut w = world();
        let a = w.agent("a");
        w.asks(a);
        let second = w.asks(a);
        w.finishes(a);
        w.answers(a, second);
        assert_eq!(w.hand(), "");
        w.asks(a);
        assert_eq!(w.hand(), "a · waits · now");
    }

    #[test]
    fn a1_an_unread_ask_rises() {
        let mut w = world();
        let a = w.agent("a");
        w.asks(a);
        assert_eq!(w.hand(), "a · waits · now");
        let first = w.priority(a).unwrap();
        assert!(first >= AGENT_BLOCKED_HEAD_START);
        w.pass(hours(1));
        assert!(w.priority(a).unwrap() > first);
    }

    #[test]
    fn a2_a_result_waits_at_the_same_rate_as_an_ask_and_does_not_fade() {
        let mut w = world();
        let a = w.agent("a");
        let b = w.agent("b");
        let result = w.finishes(a);
        w.asks(b);
        assert_eq!(w.priority(a), w.priority(b));
        w.pass(hours(144));
        assert_eq!(w.priority(a), w.priority(b));
        let hand = w.deal();
        let card = hand
            .cards
            .iter()
            .find(|card| *card.address() == w.address(a))
            .unwrap();
        assert_eq!(card.label(), "waits · 6d");
        assert_eq!(unread_from(card), result);
        w.writes_to(a);
        assert_eq!(w.hand(), "b · waits · 6d");
    }

    #[test]
    fn a3_an_fyi_is_no_card() {
        let mut w = world();
        let a = w.agent("a");
        w.sends(a, false);
        assert_eq!(w.hand(), "");
        w.asks(a);
        w.sends(a, false);
        assert_eq!(w.hand(), "a · waits · now", "an fyi hides no ask");
    }

    #[test]
    fn a4_a_message_that_mentions_nobody_or_another_agent_is_no_card() {
        let mut w = world();
        let a = w.agent("a");
        let b = w.agent("b");
        w.works(a);
        let from = Party::Agent(w.agents[&a]);
        w.post(Some(a), from, Voice::ToAgent(w.agents[&b]), "b, help");
        assert_eq!(w.hand(), "");
        w.finishes(a);
        w.works(a);
        assert_eq!(w.hand(), "a · waits · now", "and it hides nothing");
    }

    /// Mail and stops deal by priority: older waits first, and the answer
    /// in the thread the user just wrote in ahead of them all.
    #[test]
    fn pinging_mail_and_stops_deal_by_priority() {
        let mut w = world();
        let old_result = w.agent("later-alphabetically");
        let new_result = w.agent("earlier-alphabetically");
        let old_ask = w.agent("old ask");
        let stop = w.agent("stop");
        let new_ask = w.agent("new ask");
        w.finishes(old_result);
        w.pass(mins(10));
        w.finishes(new_result);
        w.pass(mins(10));
        w.asks(old_ask);
        w.pass(mins(15));
        w.stop(stop, Stop::Failed);
        w.pass(mins(12));
        w.writes_to(new_ask);
        w.asks(new_ask);
        let hand = w.deal();
        assert_eq!(
            hand.cards
                .iter()
                .map(|card| card.address().clone())
                .collect::<Vec<_>>(),
            [new_ask, old_result, new_result, old_ask, stop].map(|thread| w.address(thread)),
        );
        // Half a unit an hour; the thread just written in is live, which
        // is its place in the deal, not a bonus.
        let waited = |mins: f64| AGENT_BLOCKED_HEAD_START + 0.5 * mins / 60.0;
        assert!(hand.cards[0].live);
        assert!(hand.cards[1..].iter().all(|card| !card.live));
        for (thread, priority) in [
            (new_ask, AGENT_BLOCKED_HEAD_START),
            (old_result, waited(47.0)),
            (stop, waited(12.0)),
        ] {
            assert!((w.priority(thread).unwrap() - priority).abs() < 1e-6);
        }
    }

    #[test]
    fn a5_several_pings_are_one_card_anchored_at_the_oldest() {
        let mut w = world();
        let a = w.agent("a");
        let b = w.agent("b");
        w.finishes(a);
        w.pass(mins(10));
        w.asks(a);
        w.pass(mins(10));
        w.finishes(a);
        w.pass(mins(10));
        w.asks(a);
        assert_eq!(w.hand(), "a · waits · 30m", "from the first unseen ping");
        w.finishes(b);
        w.pass(mins(30));
        w.finishes(b);
        assert_eq!(
            w.hand(),
            "a · waits · 1h\nb · waits · 30m",
            "both threads deal from their first ping"
        );
    }

    #[test]
    fn a6_done_or_writing_holds_until_a_newer_mention() {
        let mut w = world();
        let a = w.agent("a");
        w.asks(a);
        w.done(a);
        assert_eq!(w.hand(), "");
        w.works(a);
        assert_eq!(w.hand(), "");
        w.asks(a);
        assert_eq!(w.hand(), "a · waits · now");
        w.writes_to(a);
        assert_eq!(w.hand(), "", "the user's own words see the thread");
        w.finishes(a);
        assert_eq!(w.hand(), "a · waits · now");
    }

    #[test]
    fn editing_while_it_waits_preserves_the_card() {
        let mut w = world();
        let a = w.agent("a");
        let ask = w.asks(a);
        let original = w.deal().cards[0].cursor().to_owned();
        w.pass(mins(7));
        w.record(ChatEvent::Revised {
            message: ask,
            author: w.agents[&a],
            content: vec![ContentPart::Text {
                text: "Clock clarification.".into(),
            }],
        });
        let hand = w.deal();
        assert_eq!(hand.cards[0].cursor(), original);
        assert_eq!(hand.cards[0].label(), "waits · 7m");
        assert_eq!(unread_from(&hand.cards[0]), ask);
    }

    #[test]
    fn new_words_after_done_redeal_the_same_mail() {
        let mut w = world();
        let a = w.agent("a");
        let older = w.finishes(a);
        w.done(a);
        let ask = w.asks(a);
        w.done(a);
        w.pass(mins(7));
        assert_eq!(w.hand(), "");
        w.record(ChatEvent::Revised {
            message: ask,
            author: w.agents[&a],
            content: vec![ContentPart::Text {
                text: "I need a monotonic clock.".into(),
            }],
        });
        let hand = w.deal();
        let [card] = hand.cards.as_slice() else {
            panic!("{:?}", hand.cards)
        };
        assert_eq!(unread_from(card), ask);
        assert_ne!(unread_from(card), older);
        assert_eq!(card.label(), "waits · now", "age is the revision's");
        w.done(a);
        assert_eq!(w.hand(), "");
        w.answers(a, ask);
        assert_eq!(w.hand(), "");
    }

    #[test]
    fn taken_back_words_and_recovered_stops_stay_readable_without_cards() {
        let mut w = world();
        let a = w.agent("a");
        let b = w.agent("b");
        let ask = w.asks(a);
        // Hosts no longer recover a stop; an older one's log can.
        let stop = w.stop(b, Stop::Lost);
        assert_eq!(w.deal().cards.len(), 2);
        w.record(ChatEvent::TakenBack {
            message: ask,
            version: ask.0,
            author: w.agents[&a],
        });
        assert_eq!(w.hand(), "b · lost · now");
        w.record(ChatEvent::Recovered {
            message: stop,
            content: vec![ContentPart::Text {
                text: "Work carried on.".into(),
            }],
        });
        assert_eq!(w.hand(), "");
        assert!(!w.chat.message(ask).unwrap().text().is_empty());
        assert_eq!(w.chat.message(stop).unwrap().text(), "Work carried on.");
    }

    /// Another thread held up by an empty allowance is no new arrival: the
    /// card says the cause came when it first held a thread, so it chimes
    /// once for the account, not once a thread.
    #[test]
    fn an_empty_allowance_arrives_once_for_its_account() {
        let mut w = world();
        let first = w.agent("first");
        let second = w.agent("second");
        let waits = |since| ThreadWork::AllowanceEmpty {
            account: "work".into(),
            since,
        };
        let began = UnixMs(w.ms());
        w.chat
            .set_work([(first, waits(began))].into_iter().collect());
        let [claim] = &outside_claims([(EndpointId([0; 32]), &w.chat, "lab")])[..] else {
            panic!("one cause")
        };
        let arrived = claim.latest;
        w.pass(mins(5));
        let later = UnixMs(w.ms());
        w.chat.set_work(
            [(first, waits(began)), (second, waits(later))]
                .into_iter()
                .collect(),
        );
        let [claim] = &outside_claims([(EndpointId([0; 32]), &w.chat, "lab")])[..] else {
            panic!("one cause")
        };
        assert_eq!(claim.title, "claude/work allowance empty · 2 threads wait");
        assert_eq!(claim.latest, arrived, "the second thread is no arrival");
    }

    /// An empty Claude allowance holding up fourteen threads is one card:
    /// it opens the account's notice and names the account and how many
    /// threads wait, while a failure of the work's own in another thread
    /// still deals its own. Two accounts out are a card each, and one goes
    /// once no agent waits on its account.
    #[test]
    fn an_empty_allowance_is_one_card_for_every_thread_it_holds_up() {
        let mut w = world();
        let failing = w.agent("failing");
        let held: Vec<MessageId> = (0..14).map(|n| w.agent(&format!("held {n}"))).collect();
        let since = UnixMs(w.ms());
        w.pass(mins(5));
        w.stop(failing, Stop::Failed);
        let waits = |account: &str| ThreadWork::AllowanceEmpty {
            account: account.into(),
            since,
        };
        w.chat
            .set_work(held.iter().map(|thread| (*thread, waits("work"))).collect());
        let notice = |account: &str| {
            EmptyAllowance {
                account: account.into(),
            }
            .address()
        };
        let hand = w.deal();
        let [allowance] = hand
            .cards
            .iter()
            .filter(|card| *card.address() == notice("work"))
            .collect::<Vec<_>>()[..]
        else {
            panic!("{}", w.hand())
        };
        assert_eq!(allowance.kind(), CardKind::NeedsYou);
        assert_eq!(
            allowance.heading(),
            "lab › claude/work allowance empty · 14 threads wait"
        );
        assert_eq!(allowance.label(), "needs you · 5m");
        assert!(!allowance.live, "no thread it holds up was written in");
        let failed: Vec<_> = hand
            .cards
            .iter()
            .filter(|card| *card.address() != notice("work"))
            .map(|card| (card.address().clone(), card.kind()))
            .collect();
        assert_eq!(failed, [(w.address(failing), CardKind::Stop("failed"))]);

        let mut work: Vec<_> = held[..13]
            .iter()
            .map(|thread| (*thread, waits("work")))
            .collect();
        work.push((held[13], waits("home")));
        w.chat.set_work(work);
        let titles: Vec<_> = outside_claims([(EndpointId([0; 32]), &w.chat, "lab")])
            .into_iter()
            .map(|claim| (claim.address.clone(), claim.title))
            .collect();
        assert_eq!(
            titles,
            [
                (
                    notice("home"),
                    "claude/home allowance empty · 1 thread waits".to_owned()
                ),
                (
                    notice("work"),
                    "claude/work allowance empty · 13 threads wait".to_owned()
                ),
            ]
        );
        assert_eq!(w.deal().cards.len(), 3, "{}", w.hand());

        w.chat.set_work(vec![
            (held[0], ThreadWork::Working),
            (
                held[1],
                ThreadWork::Stuck {
                    provider: "gpt".into(),
                    trouble: rho_agent_types::ModelTrouble::Unreachable,
                    since: UnixMs(1),
                },
            ),
        ]);
        assert_eq!(w.hand(), "failing · failed · now");
    }

    /// A host that came back up without the turns it had in hand is one
    /// `needs you` card for it, named for the host and counting the
    /// threads it interrupted, and no card for each of them; another
    /// host's restart is a card of its own. It goes down as each thread
    /// works again, and goes once none is interrupted.
    #[test]
    fn a_restart_is_one_card_for_the_turns_it_interrupted() {
        let mut lab = world();
        let mut home = world();
        let a = lab.agent("a");
        let b = lab.agent("b");
        let c = home.agent("c");
        let since = UnixMs(lab.ms());
        let interrupted = ThreadWork::Interrupted { since };
        lab.chat
            .set_work(vec![(a, interrupted.clone()), (b, interrupted.clone())]);
        home.chat.set_work(vec![(c, interrupted.clone())]);
        let (lab_host, home_host) = (EndpointId([0; 32]), EndpointId([1; 32]));
        let claims = |lab: &HostChat, home: &HostChat| {
            outside_claims([(lab_host, lab, "lab"), (home_host, home, "home")])
                .into_iter()
                .map(|claim| {
                    (
                        claim.address.clone(),
                        claim.title,
                        claim.context,
                        claim.kind,
                    )
                })
                .collect::<Vec<_>>()
        };
        let restart = |host| HostRestart { host }.address();
        assert_eq!(
            claims(&lab.chat, &home.chat),
            [
                (
                    restart(lab_host),
                    "lab restarted · 2 turns interrupted".to_owned(),
                    String::new(),
                    CardKind::NeedsYou
                ),
                (
                    restart(home_host),
                    "home restarted · 1 turn interrupted".to_owned(),
                    String::new(),
                    CardKind::NeedsYou
                ),
            ]
        );
        assert_eq!(
            lab.hand(),
            "lab restarted · 2 turns interrupted · needs you · now",
            "the threads are no cards of their own"
        );
        assert_eq!(
            HostRestart::from_address(&restart(lab_host)),
            Some(HostRestart { host: lab_host })
        );

        // `a` works again, as the user resumed it.
        lab.chat
            .set_work(vec![(a, ThreadWork::Working), (b, interrupted)]);
        assert_eq!(
            claims(&lab.chat, &home.chat)[0].1,
            "lab restarted · 1 turn interrupted"
        );
        lab.chat.set_work(vec![(b, ThreadWork::StoppedByYou)]);
        home.chat.set_work(Vec::new());
        assert_eq!(claims(&lab.chat, &home.chat), []);
        assert_eq!(lab.hand(), "");
    }

    /// Two hosts whose agents wait on the same empty account are one card
    /// for it, counting both hosts' threads. Switching one host leaves the
    /// card while the other still has agents waiting on the account, and
    /// switching that one too takes it away; a thread the user wrote in
    /// within the hour makes it live, so it chimes and deals first.
    #[test]
    fn hosts_on_one_empty_account_share_its_card_until_none_waits() {
        let mut lab = world();
        let mut home = world();
        let a = lab.agent("a");
        let b = lab.agent("b");
        let c = home.agent("c");
        let since = UnixMs(lab.ms());
        let waits = ThreadWork::AllowanceEmpty {
            account: "work".into(),
            since,
        };
        lab.chat
            .set_work(vec![(a, waits.clone()), (b, waits.clone())]);
        home.chat.set_work(vec![(c, waits.clone())]);
        let claims = |lab: &HostChat, home: &HostChat| {
            outside_claims([
                (EndpointId([0; 32]), lab, "lab"),
                (EndpointId([1; 32]), home, "home"),
            ])
            .into_iter()
            .map(|claim| (claim.title, claim.context, claim.spoke.is_some()))
            .collect::<Vec<_>>()
        };
        assert_eq!(
            claims(&lab.chat, &home.chat),
            [(
                "claude/work allowance empty · 3 threads wait".to_owned(),
                "lab, home".to_owned(),
                true
            )],
            "one card for the account, the user's start of each thread its words"
        );
        // Its hosts are where it is, never a thread it hangs in.
        assert!(
            outside_claims([
                (EndpointId([0; 32]), &lab.chat, "lab"),
                (EndpointId([1; 32]), &home.chat, "home"),
            ])
                .iter()
                .all(|claim| claim.hangs_in.is_none())
        );
        // `lab` switched: its agents work again.
        lab.chat
            .set_work(vec![(a, ThreadWork::Working), (b, ThreadWork::Working)]);
        assert_eq!(
            claims(&lab.chat, &home.chat),
            [(
                "claude/work allowance empty · 1 thread waits".to_owned(),
                "home".to_owned(),
                true
            )]
        );
        home.chat.set_work(vec![(c, ThreadWork::Working)]);
        assert_eq!(claims(&lab.chat, &home.chat), []);

        // Written in within the hour, a held thread makes the card live.
        home.writes_to(c);
        home.chat.set_work(vec![(c, waits)]);
        let claims: Vec<_> = outside_claims([
            (EndpointId([0; 32]), &lab.chat, "lab"),
            (EndpointId([1; 32]), &home.chat, "home"),
        ])
        .into_iter()
        .map(std::sync::Arc::new)
        .collect();
        let hand = rank(
            &Sources {
                claims: &claims,
                saids: &rho_dealer::Saids::default(),
                away: &rho_dealer::Away::default(),
            },
            &home.now,
        );
        assert!(hand.cards[0].live, "it holds up a live thread");
    }

    /// A model that refused the key holds five threads on two hosts: one
    /// card for the cause, not five, and none for a model that may answer
    /// any moment, nor for one only begun to be out; an outage is a cause
    /// of its own.
    #[test]
    fn one_cause_that_will_not_mend_is_one_card_whatever_it_holds() {
        use rho_agent_types::ModelTrouble::{Key, Outage, Unreachable};
        let mut lab = world();
        let mut home = world();
        let stuck = |provider: &str, trouble, at: u64| ThreadWork::Stuck {
            provider: provider.into(),
            trouble,
            since: UnixMs(at),
        };
        let lab_threads: Vec<_> = (0..4).map(|n| lab.agent(&format!("lab {n}"))).collect();
        let home_threads: Vec<_> = (0..3).map(|n| home.agent(&format!("home {n}"))).collect();
        let at = lab.ms();
        lab.chat.set_work(vec![
            (lab_threads[0], stuck("gpt", Key, at)),
            (lab_threads[1], stuck("gpt", Key, at + 5)),
            (lab_threads[2], stuck("gpt", Key, at)),
            (lab_threads[3], stuck("gemini", Unreachable, at)),
        ]);
        home.chat.set_work(vec![
            (home_threads[0], stuck("gpt", Key, at + 9)),
            (home_threads[1], stuck("gpt", Key, at)),
            (home_threads[2], stuck("gemini", Unreachable, at)),
        ]);
        let claims = |lab: &HostChat, home: &HostChat| {
            outside_claims([
                (EndpointId([0; 32]), lab, "lab"),
                (EndpointId([1; 32]), home, "home"),
            ])
            .into_iter()
            .map(|claim| {
                (
                    claim.address.to_string(),
                    claim.title,
                    claim.context,
                    claim.latest,
                )
            })
            .collect::<Vec<_>>()
        };
        assert_eq!(
            claims(&lab.chat, &home.chat),
            [(
                "stuck:gpt/key".to_owned(),
                "gpt key refused · 5 threads wait".to_owned(),
                "lab, home".to_owned(),
                unix(at),
            )],
            "one card, arrived as its first thread was held; a transient trouble none"
        );
        let cause = ModelCause::from_address(&rho_dealer::Address::parse("stuck:gpt/key").unwrap());
        assert_eq!(
            cause,
            Some(ModelCause {
                provider: "gpt".into(),
                trouble: Key,
            })
        );
        assert!(cause.unwrap().holds(&stuck("gpt", Key, 1)));
        assert!(
            !ModelCause {
                provider: "gpt".into(),
                trouble: Key
            }
            .holds(&stuck("gemini", Key, 1))
        );

        // Unreachable only, on both hosts: no card at all.
        lab.chat
            .set_work(vec![(lab_threads[3], stuck("gemini", Unreachable, at))]);
        home.chat
            .set_work(vec![(home_threads[2], stuck("gpt", Unreachable, at))]);
        assert_eq!(claims(&lab.chat, &home.chat), []);
        assert!(
            !lab.deal()
                .cards
                .iter()
                .any(|card| card.address().kind() == ModelCause::KIND),
            "{}",
            lab.hand()
        );

        // Out past the outage threshold, it is a cause of its own.
        lab.chat
            .set_work(vec![(lab_threads[3], stuck("gemini", Outage, at))]);
        let titles: Vec<_> = claims(&lab.chat, &home.chat)
            .into_iter()
            .map(|(_, title, ..)| title)
            .collect();
        assert_eq!(titles, ["gemini outage · 1 thread waits"]);
    }

    /// A stop older hosts posted for a model out of reach still reads in
    /// its thread but deals no card; the thread's work says it now. A
    /// lost agent's stop still deals.
    #[test]
    fn a_stop_older_hosts_posted_for_a_model_out_of_reach_deals_no_card() {
        let mut w = world();
        let stuck = w.agent("stuck");
        let lost = w.agent("lost");
        let old = w.stop(stuck, Stop::Stuck);
        w.stop(lost, Stop::Lost);
        assert_eq!(w.hand(), "lost · lost · now");
        assert!(w.chat.message(old).is_some(), "it still reads");
    }

    /// Skips of the same words read climb 20, 40, 60 minutes; opening
    /// the thread again between them says nothing and climbs on, while a
    /// newer message, an edit of the one skipped, or a reply starts the
    /// ladder again at 20.
    #[test]
    fn s6_the_skip_ladder_starts_again_on_anything_new_but_not_on_a_reopen() {
        let mut w = world();
        let a = w.agent("a");
        let ask = w.asks(a);
        let held = |w: &mut World| {
            w.skip(a, Dwell::Read);
            let skip = w.marks.get(&w.address(a)).facts().skip().unwrap();
            skip.until.duration_since(w.now.timestamp()).as_mins()
        };
        assert_eq!(held(&mut w), 20);
        w.pass(mins(21));
        // The thread opened again and read: nothing is said of it.
        assert_eq!(held(&mut w), 40, "a reopen climbs on");
        w.pass(mins(41));
        assert_eq!(held(&mut w), 60);
        w.pass(mins(61));

        w.asks(a);
        assert_eq!(held(&mut w), 20, "a newer message starts again");
        w.pass(mins(21));
        assert_eq!(held(&mut w), 40);
        w.pass(mins(41));
        let author = w.agents[&a];
        w.record(ChatEvent::Revised {
            message: ask,
            author,
            content: vec![ContentPart::Text {
                text: "the ask, put better".into(),
            }],
        });
        assert_eq!(held(&mut w), 20, "an edit starts again");
        w.pass(mins(21));
        assert_eq!(held(&mut w), 40);
        w.pass(mins(41));
        w.answers(a, ask);
        w.pass(mins(1));
        w.asks(a);
        assert_eq!(held(&mut w), 20, "a reply starts again");
    }

    /// A snooze on a quiet thread schedules it: no card until it ends,
    /// then the thread deals until done or the user writes in it; `now`
    /// or `clear` schedules nothing, and a plain snooze, as said over a
    /// card that waited, deals nothing once what waited is answered.
    #[test]
    fn z7_a_snoozed_quiet_thread_deals_when_the_snooze_ends() {
        let mut w = world();
        let a = w.agent("a");
        let b = w.agent("b");
        let c = w.agent("c");
        let d = w.agent("d");
        let ask = w.asks(d);
        assert_eq!(w.hand(), "d · waits · now");
        let remind = |w: &mut World, thread, until| {
            w.tell(Fact::Remind {
                node: w.address(thread),
                until: Until::In(until),
            });
        };
        remind(&mut w, a, hours(3));
        remind(&mut w, b, SignedDuration::ZERO);
        remind(&mut w, c, hours(1));
        w.snooze(d, hours(1));
        w.pass(mins(30));
        w.answers(d, ask);
        // Before it is due, the user's words leave a reminder as it was.
        w.writes_to(c);
        w.pass(mins(90));
        assert_eq!(w.hand(), "c · waits · 1h", "c is due, a not yet");
        w.pass(hours(1) + mins(5));
        assert_eq!(
            w.hand(),
            "a · waits · 5m\nc · waits · 2.1h",
            "a, just due, is live and deals first"
        );
        w.done(a);
        w.writes_to(c);
        assert_eq!(w.hand(), "", "done or the user's words take it back");
        w.pass(hours(5));
        assert_eq!(w.hand(), "");
    }

    #[test]
    fn refused_start_is_a_stop_not_an_ask() {
        let mut w = world();
        let thread = w.agent("a");
        let failure = w.post(
            Some(thread),
            Party::StartFailed,
            Voice::Message,
            "Could not start.",
        );
        let hand = w.deal();
        let [card] = hand.cards.as_slice() else {
            panic!("{:?}", hand.cards)
        };
        assert_eq!(card.kind(), CardKind::Stop("failed"));
        assert_eq!(card.label(), "failed · now");
        assert_eq!(unread_from(card), failure);
    }

    /// An answer in a thread the user wrote in within the hour is live:
    /// it deals ahead of older waiting, though it waited less, and a
    /// snooze still holds it.
    #[test]
    fn a7_an_answer_to_the_users_words_is_live_and_a_snooze_still_holds() {
        let mut w = world();
        let a = w.agent("a");
        let b = w.agent("b");
        w.asks(b);
        w.pass(hours(2));
        w.writes_to(a);
        w.pass(mins(5));
        w.finishes(a);
        assert_eq!(w.hand(), "a · waits · now\nb · waits · 2.1h");
        let live = |w: &World| {
            w.deal()
                .cards
                .iter()
                .map(|card| card.live)
                .collect::<Vec<_>>()
        };
        assert_eq!(live(&w), [true, false]);
        w.pass(mins(55));
        assert_eq!(live(&w), [false, false], "an hour after the user wrote");
        assert_eq!(w.hand(), "b · waits · 3h\na · waits · 55m");

        w.snooze(a, hours(4));
        w.pass(mins(30));
        w.writes_to(a);
        w.pass(mins(1));
        w.asks(a);
        assert!(
            w.priority(a).is_none(),
            "an answer within the hour waits behind the snooze"
        );
    }

    /// A skip holds the card out while the thread says the same, counted
    /// apart; a flash is nothing new, while an edit of the mail or a newer
    /// message brings it back at once.
    #[test]
    fn s3_a_skip_holds_until_a_newer_message_or_an_edit() {
        let mut w = world();
        let a = w.agent("a");
        let ask = w.asks(a);
        w.skip(a, Dwell::Read);
        assert_eq!(w.hand(), "");
        assert_eq!(w.deal().skipped, [w.address(a)]);
        w.works(a);
        w.pass(mins(19));
        assert_eq!(w.hand(), "", "a flash is nothing new");
        let author = w.agents[&a];
        w.record(ChatEvent::Revised {
            message: ask,
            author,
            content: vec![ContentPart::Text {
                text: "the ask, put better".into(),
            }],
        });
        assert_eq!(w.hand(), "a · waits · 19m", "an edit breaks the skip");
        assert!(w.deal().skipped.is_empty());

        w.skip(a, Dwell::Glanced);
        assert_eq!(w.hand(), "");
        w.pass(mins(1));
        w.asks(a);
        assert_eq!(w.hand(), "a · waits · 20m", "a newer message breaks it");
        w.pass(mins(1));
        w.skip(a, Dwell::Read);
        w.pass(mins(20));
        assert_eq!(w.hand(), "a · waits · 41m", "and it runs out");
    }

    #[test]
    fn a8_done_through_a_message_leaves_the_mentions_after_it() {
        let mut w = world();
        let a = w.agent("a");
        let b = w.agent("b");
        w.finishes(a);
        let result = w.newest(a);
        w.pass(mins(1));
        w.asks(a);
        w.done_through(a, result);
        assert_eq!(w.hand(), "a · waits · now", "the ask came after the done");
        w.done(a);
        assert_eq!(w.hand(), "");
        // An older build's "marked read" is a done that takes nothing back:
        // it handles an ask as well as a result.
        w.asks(b);
        w.reads(b);
        assert_eq!(w.hand(), "");
    }

    #[test]
    fn a9_a_mention_on_a_tangent_is_the_tangent_threads_card() {
        let mut w = world();
        let a = w.agent("a");
        let reply = w.sends(a, false);
        let trigger = w.sends_under(a, Some(reply), true);
        let hand = w.deal();
        assert_eq!(*hand.cards[0].address(), w.address(reply));
        assert_eq!(unread_from(&hand.cards[0]), trigger);
        // Its card says the thread it hangs in, the agent's, beside its own.
        let hangs_in = w.chat.name(a).unwrap();
        assert!(!hangs_in.is_empty());
        assert_eq!(hand.cards[0].hangs_in(), Some(hangs_in.as_str()));
        assert_eq!(hand.cards[0].context(), "", "where it hangs is no context");
        assert_ne!(hand.cards[0].title(), hangs_in);
        w.done(a);
        assert_eq!(w.deal().cards.len(), 1);
        w.done(reply);
        assert!(w.deal().cards.is_empty());
    }

    #[test]
    fn a10_another_agents_message_is_context_never_unread() {
        let mut w = world();
        let parent = w.agent("parent");
        let child = w.agent_under("child", Some(parent));
        // The child reports to its parent in the parent's thread.
        let from = Party::Agent(w.agents[&child]);
        w.post(
            Some(parent),
            from,
            Voice::ToAgent(w.agents[&parent]),
            "done, parent",
        );
        assert_eq!(w.hand(), "");
        w.asks(parent);
        assert_eq!(w.hand(), "parent · waits · now");
    }

    #[test]
    fn a11_an_agent_made_by_an_agent_deals_only_by_mentioning_the_user() {
        let mut w = world();
        let parent = w.agent("parent");
        let child = w.agent_under("child", Some(parent));
        w.works(child);
        assert_eq!(w.hand(), "");
        w.asks(child);
        let hand = w.deal();
        assert_eq!(*hand.cards[0].address(), w.address(child));
        assert_eq!(w.hand(), "child · waits · now");
    }

    #[test]
    fn a_stop_is_mail_until_answered_and_a_new_stop_waits_again() {
        let mut w = world();
        let a = w.agent("a");
        let b = w.agent("b");
        let first = w.stop(a, Stop::Failed);
        w.pass(mins(2));
        w.stop(b, Stop::Lost);
        assert_eq!(w.hand(), "a · failed · 2m\nb · lost · now");
        let card = &w.deal().cards[0];
        assert_eq!(unread_from(card), first);
        w.done(a);
        w.writes_to(b);
        assert_eq!(w.hand(), "");
        w.pass(mins(1));
        let second = w.stop(a, Stop::Failed);
        w.done_through(a, Seen::Topic(first.0.0));
        assert_eq!(w.hand(), "a · failed · now");
        assert_eq!(unread_from(&w.deal().cards[0]), second);
    }

    /// Done reads the whole thread through its newest mail: both pings
    /// go at once, and only a newer ping or an edit deals it again.
    #[test]
    fn a15_done_settles_every_ping_in_view_and_only_newer_mail_deals_again() {
        let mut w = world();
        let thread = w.agent("two asks");
        let first = w.asks(thread);
        w.pass(mins(3));
        let second = w.stop(thread, Stop::Failed);
        let dealt = w.deal().cards.remove(0);
        assert_eq!(unread_from(&dealt), first);
        assert_eq!(dealt.seen(), Seen::Topic(second.0.0));

        w.done(thread);
        assert_eq!(w.hand(), "", "the stop was in view too");
        w.pass(mins(5));
        w.record(ChatEvent::Revised {
            message: first,
            author: w.agents[&thread],
            content: vec![ContentPart::Text {
                text: "A different question about the same clock.".into(),
            }],
        });
        assert_eq!(w.hand(), "two asks · waits · now");
        w.done(thread);
        assert_eq!(w.hand(), "");
        w.pass(mins(1));
        let third = w.asks(thread);
        let next = w.deal().cards.remove(0);
        assert_eq!(
            (unread_from(&next), next.label().as_str()),
            (third, "waits · now")
        );
    }

    /// Undo takes the done back: the card returns as it was, waiting from
    /// its oldest unread mail.
    #[test]
    fn undoing_done_brings_the_thread_back_as_it_was() {
        let mut w = world();
        let thread = w.agent("two asks");
        w.asks(thread);
        w.pass(mins(3));
        w.asks(thread);
        let before = w.hand();
        assert_eq!(before, "two asks · waits · 3m");
        let done = w.done(thread);
        assert_eq!(w.hand(), "");
        w.tell(Fact::Retract { of: done });
        assert_eq!(w.hand(), before);
    }

    /// A card read before an edit, as an inspection holds it, settles
    /// only what it saw: the edit and the ping after it still deal.
    #[test]
    fn done_on_what_was_seen_before_an_edit_leaves_the_edit() {
        let mut w = world();
        let thread = w.agent("the clock");
        let first = w.asks(thread);
        let dealt = w.deal().cards.remove(0);
        w.pass(mins(4));
        let second = w.asks(thread);
        w.pass(mins(7));
        let edit = w.record(ChatEvent::Revised {
            message: first,
            author: w.agents[&thread],
            content: vec![ContentPart::Text {
                text: "A different question about the same clock.".into(),
            }],
        });
        let edited = w.deal().cards.remove(0);
        assert_eq!(unread_from(&edited), first);
        assert_eq!(edited.seen(), Seen::Topic(edit.0.0));
        assert_eq!(edited.cursor(), format!("{}/{}", first.0.0, second.0.0));

        w.done_through(thread, dealt.seen());
        let next = w.deal().cards.remove(0);
        assert_eq!(unread_from(&next), second);
        assert_eq!(next.label(), "waits · 7m");
        w.done_through(thread, next.seen());
        assert_eq!(w.hand(), "", "the live card saw the edit");
    }

    /// The user's replies read the thread: later mail deals from where
    /// the newest one left off.
    #[test]
    fn a_reply_reads_the_thread_and_only_later_mail_deals() {
        let mut w = world();
        let a = w.agent("a");
        w.stop(a, Stop::Failed);
        let answered = w.asks(a);
        w.answers(a, answered);
        w.sends(a, false);
        let next = w.finishes(a);
        w.pass(mins(3));
        w.asks(a);

        let card = &w.deal().cards[0];
        assert_eq!(unread_from(card), next);
        assert_eq!(card.label(), "waits · 3m");
        w.answers(a, next);
        assert_eq!(w.hand(), "", "the reply came after the newest ask too");
    }

    #[test]
    fn the_first_waiting_mail_anchors_the_card_even_as_new_mail_arrives() {
        let mut w = world();
        let a = w.agent("a");
        let ask = w.asks(a);
        w.pass(mins(2));
        w.stop(a, Stop::Failed);
        let deal = w.deal();
        let card = &deal.cards[0];
        assert_eq!(card.label(), "waits · 2m");
        assert_eq!(unread_from(card), ask);
        w.mute(a);
        assert_eq!(w.hand(), "");
    }

    fn label(name: &str) -> LabelName {
        LabelName::parse(name).unwrap()
    }

    /// `chat.Label`: a thread's card carries its labels, its tangents'
    /// cards too, bare while no other attached host has a label of that
    /// name, and with the host's name once one does.
    #[test]
    fn a_card_carries_its_threads_labels_as_the_window_shows_them() {
        let mut w = world();
        let a = w.agent("a");
        w.record(ChatEvent::Label {
            name: label("rho"),
            binding: Some(LabelBinding::Dir("~/src/rho".into())),
        });
        w.record(ChatEvent::Tagged {
            thread: a,
            labels: vec![label("rho"), label("flaky")],
        });
        let progress = w.sends(a, false);
        w.sends_under(a, Some(progress), true);
        w.asks(a);
        let labels = |w: &World| {
            w.deal()
                .cards
                .iter()
                .map(|card| card.labels().to_vec())
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&w), [["rho", "flaky"], ["rho", "flaky"]]);
        let mut other = world();
        other.record(ChatEvent::Label {
            name: label("tide"),
            binding: Some(LabelBinding::Tag),
        });
        w.others.push(other.chat);
        assert_eq!(labels(&w)[0], ["rho", "flaky"], "tide is no clash");
        let mut other = world();
        other.record(ChatEvent::Label {
            name: label("rho"),
            binding: Some(LabelBinding::Tag),
        });
        w.others.push(other.chat);
        assert_eq!(labels(&w)[0], ["rho@lab", "flaky"]);
        assert_eq!(w.hand(), "a · waits · now\nupdate · waits · now");
    }

    #[test]
    fn an_old_deadline_on_a_thread_deals_nothing() {
        let mut w = world();
        let a = w.agent("a");
        w.tell(Fact::Deadline {
            node: w.address(a),
            by: Until::In(SignedDuration::from_hours(-1)),
            lead_days: 1,
        });
        assert_eq!(w.hand(), "");
    }

    /// What a thread's card reads of its mail, kept as the mail comes, is
    /// what reading all its mail says: which mail pings the user, the
    /// user's last post and how far the user's posts read it, and the
    /// unread mail that waited longest and how long the newest has, for
    /// every point the thread may be read to.
    #[test]
    fn a_thread_reads_what_all_its_mail_says() {
        use crate::random_log::{Dice, random_log};
        let mut dice = Dice(0x5851_f42d_4c95_7f2d);
        let mut checked = 0;
        for round in 0..40 {
            let length = 30 + dice.roll(120);
            let mut chat = HostChat::default();
            for record in random_log(&mut dice, length) {
                chat.tell(&record);
            }
            for thread in chat.messages().map(|mail| mail.id).collect::<Vec<_>>() {
                // All its mail, read as cards read it before it was kept.
                let mut ids: Vec<MessageId> = chat.children(Some(thread)).to_vec();
                if chat.subthread_of(thread) == thread {
                    ids.push(thread);
                }
                ids.sort();
                let all: Vec<&Message> = ids.iter().filter_map(|id| chat.message(*id)).collect();
                let mentions: Vec<&Message> = all
                    .iter()
                    .copied()
                    .filter(|mail| mail.pings_user())
                    .collect();
                let user = all.iter().copied().filter(|mail| mail.from == Party::User);
                let mail = ThreadMail::of(&chat, thread);
                let ids_of =
                    |mails: &[&Message]| mails.iter().map(|mail| mail.id).collect::<Vec<_>>();
                assert_eq!(ids_of(&mail.mentions()), ids_of(&mentions), "round {round}");
                assert_eq!(
                    mail.user_wrote().map(|mail| mail.id),
                    user.clone().last().map(|mail| mail.id),
                    "round {round}"
                );
                assert_eq!(
                    mail.replied(),
                    user.filter_map(replied_through).max(),
                    "round {round}"
                );
                assert_eq!(
                    mail.newest_version(),
                    mentions.iter().map(|mail| mail.version().0).max(),
                    "round {round}"
                );
                let throughs =
                    std::iter::once(None).chain((0..=length + 1).map(|at| Some(ChatSeq(at))));
                for through in throughs {
                    let seen = SeenMail {
                        through,
                        exact: BTreeMap::new(),
                    };
                    let mut unseen: Vec<&Message> = mentions
                        .iter()
                        .copied()
                        .filter(|mail| through.is_none_or(|through| mail.version().0 > through))
                        .collect();
                    unseen.sort_by_key(|mail| mail.ping_since(through).0);
                    let expected = unseen.first().map(|oldest| {
                        let newest = unseen.iter().map(|mail| mail.ping_since(through)).max();
                        (oldest.id, newest.unwrap())
                    });
                    assert_eq!(
                        mail.unseen_ends(&seen)
                            .map(|(oldest, newest)| (oldest.id, newest)),
                        expected,
                        "round {round}: thread {thread:?} read through {through:?}"
                    );
                    checked += usize::from(expected.is_some());
                }
            }
        }
        assert!(
            checked > 1000,
            "the logs held unread mail to find: {checked}"
        );
    }

    /// A reply moved under a thread from before it is older than the
    /// thread's own words: the user's last post in the thread is still the
    /// newest of them, the thread's own.
    #[test]
    fn the_users_last_post_is_the_newest_wherever_it_hangs() {
        let mut w = world();
        let root = w.post(None, Party::User, Voice::Message, "a thread");
        let early = w.post(Some(root), Party::User, Voice::Message, "an early idea");
        let thread = w.post(Some(early), Party::User, Voice::Message, "a later word");
        w.record(ChatEvent::Reparented {
            message: thread,
            parent: None,
        });
        w.record(ChatEvent::Reparented {
            message: early,
            parent: Some(thread),
        });
        let mail = ThreadMail::of(&w.chat, thread);
        assert_eq!(mail.user_wrote().map(|mail| mail.id), Some(thread));
    }
}
