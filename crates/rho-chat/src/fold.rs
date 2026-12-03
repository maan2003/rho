//! A host's log folded into its forest: every message, where each hangs,
//! what each thread is named and labelled, the host's labels, and who is
//! a member of what.
//!
//! A thread is a root the user or an agent started: not deleted, and not
//! the container of agent mail, posted as one agent's words to another
//! ([`Voice::ToAgent`]), which no one reads as a thread. Replies hang
//! under it; a thread under a message below a root is a tangent, which
//! carries its root's labels.
//!
//! The fold is told each record once, oldest first, and answers what the
//! record changed ([`Told`]) so a screen refreshes only that. A client
//! that starts reads the forest from its copy instead of the records
//! ([`crate::cache`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Bound;

use rho_agent_types::{
    Address, AgentId, ChatEvent, ChatRecord, ChatSeq, LabelBinding, LabelName, Message, MessageId,
    Revision, ThreadWork, UnixMs, Voice, one_line,
};
use senax_encoder::{Decode, Encode};

/// The most bytes of a thread's status words: more than any row shows, and
/// little enough that a log pasted whole as one line is cheap to list.
pub const STATUS_BYTES: usize = 1024;

/// Whether a message's words count towards its thread's status: not
/// deleted or taken back.
fn counts(mail: &Message) -> bool {
    !matches!(
        mail.revision,
        Revision::Deleted | Revision::TakenBack { .. }
    )
}

/// Whether `mail` is a flash the host deleted. A flash is the now: the
/// host deletes it once newer mail shows and never brings it back, so the
/// fold lets one that nothing hangs under go ([`HostChat::let_go`]). A
/// thread that worked all day reads its mail, not every flash it showed.
/// What a thread is called when nothing named it: the first line of its
/// message, after the `:tokens` a user's opening leads with
/// ([`rho_tokens::subject`]). An opening of tokens alone is called by them.
pub fn subject(message: &Message) -> String {
    let headline = message.headline();
    // A leading token starts the first line, so most messages need no
    // more than it.
    if message.from != Address::User || !headline.starts_with(':') {
        return headline;
    }
    let text = message.text();
    let about = one_line(rho_tokens::subject(&text));
    if about.is_empty() { headline } else { about }
}

fn expired(mail: &Message) -> bool {
    mail.voice == Voice::Flash && mail.revision == Revision::Deleted
}

/// What one record changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Told {
    /// A message was posted, in the thread named.
    Posted {
        message: MessageId,
        thread: MessageId,
    },
    /// A message and what hangs under it moved; the thread it was in and
    /// the one it is in now (each `None` for the roots).
    Moved {
        message: MessageId,
        from: Option<MessageId>,
        to: Option<MessageId>,
    },
    /// A mail's content or a thread's members, name or labels changed.
    Thread(MessageId),
    /// The host's labels changed: what one binds, its name, or that it is
    /// gone. Every thread that carried a renamed or removed one is touched
    /// ([`HostChat::touched`]).
    Labels,
    /// A record that changed nothing.
    Nothing,
}

/// A thread's head: what a screen names it by, and whom a message in it
/// reaches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: MessageId,
    pub name: String,
    /// From the root down to this thread: each thread's id and name.
    pub path: Vec<(MessageId, String)>,
    pub members: Vec<AgentId>,
}

/// What the log says of a message beyond its words, kept beside it in
/// the client's copy ([`crate::cache`]): what names it, the labels it
/// carries as a thread, and who is a member of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub(crate) struct Facts {
    pub name: Option<String>,
    pub labels: Vec<LabelName>,
    /// What each agent last said about it: joined or left.
    pub members: Vec<(AgentId, bool)>,
    #[senax(default)]
    pub canvas: Option<ThreadCanvas>,
}

/// A thread's canvas as the log last set it (`chat.Canvas`): the agent
/// that drew it, and the record that set this version of its source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct ThreadCanvas {
    pub agent: AgentId,
    pub version: ChatSeq,
}

/// The threads an agent joined, for the client's copy.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) struct Joins {
    /// The first it joined, where a stop it did not choose draws the user.
    pub first: MessageId,
    /// Each thread it joined, the latest join last.
    pub joined: Vec<MessageId>,
}

/// The threads a long history is read on: one a core, but one left for
/// the window, which draws its first frames meanwhile. Asked once: the
/// asking reads the process's CPU limits.
pub(crate) fn cores() -> usize {
    static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CORES.get_or_init(|| {
        std::thread::available_parallelism().map_or(1, |cores| cores.get().saturating_sub(1).max(1))
    })
}

/// `make` of each run of `items`, in order, a run on each core: how much
/// mail is read and claimed at once. A run is at least `least` long, as
/// a thread is not worth starting for less; a single run is made here.
pub(crate) fn on_cores<I: Sync, T: Send>(
    items: &[I],
    least: usize,
    make: impl Fn(&[I]) -> T + Sync,
) -> Vec<T> {
    if items.len() <= least {
        return vec![make(items)];
    }
    let run = items.len().div_ceil(cores()).max(least).max(1);
    std::thread::scope(|scope| {
        let runs: Vec<_> = items
            .chunks(run)
            .map(|items| scope.spawn(|| make(items)))
            .collect();
        runs.into_iter()
            .map(|run| {
                run.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

/// One host's forest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostChat {
    /// The newest record told.
    pub head: ChatSeq,
    messages: BTreeMap<MessageId, Message>,
    pub(crate) text: rho_places::TextIndex<MessageId>,
    /// Each message's children in log order; `None` holds the roots. An
    /// expired flash that nothing hangs under is in neither this nor
    /// `messages` ([`expired`]).
    children: BTreeMap<Option<MessageId>, Vec<MessageId>>,
    names: HashMap<MessageId, String>,
    /// What each of the host's labels binds.
    labels: BTreeMap<LabelName, LabelBinding>,
    /// The labels each thread carries, as the host last tagged it; none
    /// for one that carries none.
    tags: HashMap<MessageId, Vec<LabelName>>,
    /// Each thread's canvas, for one that has one.
    canvases: HashMap<MessageId, ThreadCanvas>,
    work: BTreeMap<MessageId, ThreadWork>,
    /// What each agent last said about each thread: joined or left.
    members: BTreeMap<(MessageId, AgentId), bool>,
    /// The first thread each agent joined: its thread, the one it started
    /// from, where a stop it did not choose draws the user.
    first_joined: BTreeMap<AgentId, MessageId>,
    /// The threads each agent joined, the latest join last: a swarm's
    /// standing agent joins each thread put under its label.
    joins: BTreeMap<AgentId, Vec<MessageId>>,
    /// The newest record that changed each message, anything under it,
    /// or where it hangs ([`Self::touched`]).
    touched: HashMap<MessageId, ChatSeq>,
    /// The same, oldest first ([`Self::touched_since`]).
    by_touch: BTreeSet<(ChatSeq, MessageId)>,
    /// What each thread's mail says of it ([`Self::thread_activity`]),
    /// kept as each record changes it.
    activity: HashMap<MessageId, Activity>,
    /// What the mail right under each thread asks of the user
    /// ([`Self::asks`]), kept the same way.
    asks: HashMap<MessageId, Asks>,
}

/// The mail of a thread that says its status: itself and what hangs right
/// under it, as [`HostChat::reading_order`] reads them. Each message's
/// part is kept, so one that goes leaves the next newest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Activity {
    /// The project's words to the user, by the version shown.
    said: BTreeSet<(ChatSeq, MessageId)>,
    /// The same, by when each version was written.
    written: BTreeSet<(UnixMs, MessageId)>,
    /// The user's words, by where they read: the thread's own first, then
    /// what hangs under it.
    user: BTreeSet<(bool, MessageId)>,
    /// The flashes, by when each was first posted.
    flashes: BTreeSet<MessageId>,
}

/// What the mail right under a thread asks of the user, for the thread's
/// card ([`crate::cards`]), kept as each record changes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Asks {
    /// Each message that pings the user ([`Message::pings_user`]).
    pub(crate) pings: BTreeSet<MessageId>,
    /// The same, by the version each shows.
    pub(crate) versions: BTreeSet<(ChatSeq, MessageId)>,
    /// Those of them that show another version than their post.
    pub(crate) revised: BTreeSet<MessageId>,
    /// The user's posts, whatever became of them.
    pub(crate) user: BTreeSet<MessageId>,
    /// How far each of those read the thread ([`replied_through`]).
    pub(crate) replied: BTreeSet<(ChatSeq, MessageId)>,
}

impl Asks {
    fn count(&mut self, id: MessageId, part: Part, add: bool) {
        if let Some(version) = part.ping {
            put(&mut self.pings, id, add);
            put(&mut self.versions, (version, id), add);
            if version != id.0 {
                put(&mut self.revised, id, add);
            }
        }
        if let Some(replied) = part.user_post {
            put(&mut self.user, id, add);
            if let Some(replied) = replied {
                put(&mut self.replied, (replied, id), add);
            }
        }
    }
}

/// How far a user's post read its thread. A reply records it. An older
/// post that does not, addressed or not, was written with everything
/// before it in view.
pub(crate) fn replied_through(post: &Message) -> Option<ChatSeq> {
    match post.thread_reply {
        Some(reply) => reply.settles.map(|seen| seen.version),
        None => Some(post.id.0),
    }
}

/// Adds `item` to `set`, or takes it away.
fn put<T: Ord>(set: &mut BTreeSet<T>, item: T, add: bool) {
    match add {
        true => set.insert(item),
        false => set.remove(&item),
    };
}

/// What one message adds to a thread's [`Activity`] and [`Asks`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Part {
    said: Option<(ChatSeq, UnixMs)>,
    user: bool,
    flash: bool,
    /// The version it shows, when it pings the user.
    ping: Option<ChatSeq>,
    /// How far it read the thread, when the user posted it.
    user_post: Option<Option<ChatSeq>>,
}

impl Part {
    fn of(mail: &Message) -> Self {
        let counted = counts(mail);
        Part {
            // The project's words: a message or a flash, never one agent's
            // words to another.
            said: (counted && mail.from != Address::User && mail.to_user()).then(|| mail.version()),
            user: counted && mail.from == Address::User,
            flash: mail.flash_deadline().is_some(),
            ping: mail.pings_user().then(|| mail.version().0),
            user_post: (mail.from == Address::User).then(|| replied_through(mail)),
        }
    }
}

impl Activity {
    /// Adds `part`, `id`'s, or takes it away; `under` when `id` hangs
    /// under the thread rather than being it.
    fn count(&mut self, id: MessageId, under: bool, part: Part, add: bool) {
        if let Some((version, at)) = part.said {
            put(&mut self.said, (version, id), add);
            put(&mut self.written, (at, id), add);
        }
        if part.user {
            put(&mut self.user, (under, id), add);
        }
        if part.flash {
            put(&mut self.flashes, id, add);
        }
    }
}

impl HostChat {
    pub fn tell(&mut self, record: &ChatRecord) -> Told {
        if record.seq <= self.head {
            return Told::Nothing;
        }
        self.head = record.seq;
        match &record.event {
            ChatEvent::Posted { parent, .. } => {
                let Some(message) = Message::from_record(record) else {
                    return Told::Nothing;
                };
                let id = message.id;
                self.children.entry(*parent).or_default().push(id);
                self.messages.insert(id, message);
                self.refresh_text_tree(id, true);
                self.touch(id, record.seq);
                self.count_activity(id, true);
                Told::Posted {
                    message: id,
                    thread: self.thread_of(id),
                }
            }
            ChatEvent::Reparented { message, parent } => {
                let Some(from) = self.messages.get(message).map(|found| found.parent) else {
                    return Told::Nothing;
                };
                if from == *parent || self.is_above_or_self(*message, *parent) {
                    return Told::Nothing;
                }
                self.count_activity(*message, false);
                if let Some(siblings) = self.children.get_mut(&from) {
                    siblings.retain(|sibling| sibling != message);
                    if siblings.is_empty() {
                        self.children.remove(&from);
                    }
                }
                if let Some(from) = from {
                    self.touch(from, record.seq);
                }
                let siblings = self.children.entry(*parent).or_default();
                let slot = siblings.partition_point(|id| id < message);
                siblings.insert(slot, *message);
                self.messages.get_mut(message).expect("checked").parent = *parent;
                if let Some(from) = from {
                    self.let_go(from);
                }
                self.count_activity(*message, true);
                self.refresh_text_tree(*message, false);
                // Each message under it is somewhere else now too.
                let mut moved = vec![*message];
                while let Some(id) = moved.pop() {
                    self.touch(id, record.seq);
                    moved.extend_from_slice(self.children(Some(id)));
                }
                Told::Moved {
                    message: *message,
                    from,
                    to: *parent,
                }
            }
            // What projects were is said again after them as labels,
            // tags and moves (`rho_agent_types::ChatEvent::Project`).
            ChatEvent::Project { .. } | ChatEvent::Standing { .. } | ChatEvent::Retired { .. } => {
                Told::Nothing
            }
            ChatEvent::Label { name, binding } => {
                match binding {
                    Some(binding) => {
                        self.labels.insert(name.clone(), binding.clone());
                    }
                    None => {
                        self.labels.remove(name);
                        self.retag(record.seq, name, None);
                    }
                }
                Told::Labels
            }
            ChatEvent::LabelRenamed { from, to } => {
                if from == to {
                    return Told::Nothing;
                }
                if let Some(binding) = self.labels.remove(from) {
                    self.labels.insert(to.clone(), binding);
                }
                self.retag(record.seq, from, Some(to));
                Told::Labels
            }
            ChatEvent::Tagged { thread, labels } => {
                if !self.messages.contains_key(thread) {
                    return Told::Nothing;
                }
                let mut whole: Vec<LabelName> = Vec::with_capacity(labels.len());
                for label in labels {
                    if !whole.contains(label) {
                        whole.push(label.clone());
                    }
                }
                if whole.is_empty() {
                    self.tags.remove(thread);
                } else {
                    self.tags.insert(*thread, whole);
                }
                self.touch_tree(*thread, record.seq);
                Told::Thread(*thread)
            }
            ChatEvent::Joined { thread, agent } => {
                self.members.insert((*thread, *agent), true);
                self.first_joined.entry(*agent).or_insert(*thread);
                let joins = self.joins.entry(*agent).or_default();
                joins.retain(|joined| joined != thread);
                joins.push(*thread);
                self.touch(*thread, record.seq);
                Told::Thread(*thread)
            }
            ChatEvent::Left { thread, agent } => {
                self.members.insert((*thread, *agent), false);
                self.touch(*thread, record.seq);
                Told::Thread(*thread)
            }
            ChatEvent::Edited { message, .. }
            | ChatEvent::Revised { message, .. }
            | ChatEvent::TakenBack { message, .. }
            | ChatEvent::Recovered { message, .. }
            | ChatEvent::Deleted { message } => {
                if !self.messages.contains_key(message) {
                    return Told::Nothing;
                }
                self.count_activity(*message, false);
                let mail = self.messages.get_mut(message).expect("checked");
                mail.apply_revision(record);
                self.count_activity(*message, true);
                self.refresh_text(*message, true);
                self.touch(*message, record.seq);
                let told = Told::Thread(self.subthread_of(*message));
                self.let_go(*message);
                told
            }
            ChatEvent::Canvas { thread, agent } => {
                if !self.messages.contains_key(thread) {
                    return Told::Nothing;
                }
                match agent {
                    Some(agent) => {
                        let canvas = ThreadCanvas {
                            agent: *agent,
                            version: record.seq,
                        };
                        self.canvases.insert(*thread, canvas);
                    }
                    None => {
                        self.canvases.remove(thread);
                    }
                }
                self.touch(*thread, record.seq);
                Told::Thread(*thread)
            }
            ChatEvent::Named { thread, name } => {
                if !self.messages.contains_key(thread) {
                    return Told::Nothing;
                }
                let name = one_line(name);
                if name.is_empty() {
                    self.names.remove(thread);
                } else {
                    self.names.insert(*thread, name);
                }
                self.touch(*thread, record.seq);
                Told::Thread(*thread)
            }
        }
    }

    /// Takes `from` off every thread that carries it, putting `to` in its
    /// place when there is one: a label renamed or removed on the host.
    fn retag(&mut self, seq: ChatSeq, from: &LabelName, to: Option<&LabelName>) {
        for thread in self.carrying(from) {
            let labels = self.tags.get_mut(&thread).expect("found above");
            let at = labels
                .iter()
                .position(|label| label == from)
                .expect("found");
            match to {
                Some(to) if !labels.contains(to) => labels[at] = to.clone(),
                _ => {
                    labels.remove(at);
                }
            }
            if labels.is_empty() {
                self.tags.remove(&thread);
            }
            self.touch_tree(thread, seq);
        }
    }

    /// The threads that carry `label` as the host last tagged them.
    pub(crate) fn carrying(&self, label: &LabelName) -> Vec<MessageId> {
        self.tags
            .iter()
            .filter(|(_, labels)| labels.contains(label))
            .map(|(thread, _)| *thread)
            .collect()
    }

    /// Notes that `seq` changed `id` and everything under it, as a
    /// tangent carries its root's labels.
    fn touch_tree(&mut self, id: MessageId, seq: ChatSeq) {
        let mut changed = vec![id];
        while let Some(id) = changed.pop() {
            self.touch(id, seq);
            changed.extend_from_slice(self.children(Some(id)));
        }
    }

    /// Lets `id` go when it is an expired flash that nothing hangs under
    /// ([`expired`]): what it touched stays noted, so a reader learns it
    /// went.
    fn let_go(&mut self, id: MessageId) {
        let Some(mail) = self.messages.get(&id).filter(|mail| expired(mail)) else {
            return;
        };
        if !self.children(Some(id)).is_empty() {
            return;
        }
        let parent = mail.parent;
        // What the thread's card counts of it, such as a post of the
        // user's whatever became of it, goes with it.
        self.count_activity(id, false);
        if let Some(siblings) = self.children.get_mut(&parent) {
            siblings.retain(|sibling| *sibling != id);
            if siblings.is_empty() {
                self.children.remove(&parent);
            }
        }
        self.messages.remove(&id);
        self.text.remove(&id);
        if let Some(parent) = parent {
            self.let_go(parent);
        }
    }

    // Visibility depends on the containing root. A move or a root's audience
    // change can expose or hide descendants without changing their bodies.
    fn refresh_text_tree(&mut self, root: MessageId, changed: bool) {
        self.refresh_text(root, changed);
        let mut descendants = self.children(Some(root)).to_vec();
        while let Some(id) = descendants.pop() {
            self.refresh_text(id, false);
            descendants.extend_from_slice(self.children(Some(id)));
        }
    }

    fn refresh_text(&mut self, id: MessageId, changed: bool) {
        let Some(mail) = self.searchable(id) else {
            self.text.remove(&id);
            return;
        };
        if changed || !self.text.contains(&id) {
            let (words, time) = (crate::reading::body(&mail.content), mail.version().1.0);
            self.text.update(id, words, time);
        }
    }

    /// `id`, when a search finds it: what shows to the user.
    fn searchable(&self, id: MessageId) -> Option<&Message> {
        self.messages.get(&id).filter(|mail| {
            mail.revision != Revision::Deleted
                && !self.agent_only(id)
                && !self.agent_only(self.root_of(id))
        })
    }

    /// The words of every message a search finds, made on every core:
    /// on a long history, much of reading it in.
    fn text_of_all(&self) -> rho_places::TextIndex<MessageId> {
        let ids: Vec<MessageId> = self.messages.keys().copied().collect();
        on_cores(&ids, 1, |ids| {
            let mut text = rho_places::TextIndex::default();
            for &id in ids {
                if let Some(mail) = self.searchable(id) {
                    let words = crate::reading::body(&mail.content);
                    text.update(id, words, mail.version().1.0);
                }
            }
            text
        })
        .into_iter()
        .collect()
    }

    /// What every thread's mail says of it and asks of the user
    /// ([`Self::count_activity`] of every message), made on every core:
    /// each counts the threads of its own share, so a thread's mail is
    /// counted in the order it is posted, as the log folds it.
    fn activity_of_all(&self) -> (HashMap<MessageId, Activity>, HashMap<MessageId, Asks>) {
        let mail: Vec<&Message> = self.messages.values().collect();
        let parts: Vec<(MessageId, Option<MessageId>, Part)> = on_cores(&mail, 1, |mail| {
            mail.iter()
                .map(|mail| (mail.id, mail.parent, Part::of(mail)))
                .filter(|(.., part)| *part != Part::default())
                .collect::<Vec<_>>()
        })
        .concat();
        let shares: Vec<usize> = (0..cores()).collect();
        let share_of = |thread: MessageId| thread.0.0 as usize % shares.len();
        let counted = on_cores(&shares, 1, |share| {
            let mut activity: HashMap<MessageId, Activity> = HashMap::new();
            let mut asks: HashMap<MessageId, Asks> = HashMap::new();
            for &(id, parent, part) in &parts {
                if share_of(id) == share[0] {
                    activity.entry(id).or_default().count(id, false, part, true);
                }
                if let Some(parent) = parent.filter(|parent| share_of(*parent) == share[0]) {
                    activity
                        .entry(parent)
                        .or_default()
                        .count(id, true, part, true);
                    asks.entry(parent).or_default().count(id, part, true);
                }
            }
            activity.retain(|_, activity| *activity != Activity::default());
            asks.retain(|_, asks| *asks != Asks::default());
            (activity, asks)
        });
        let mut activity = HashMap::with_capacity(counted.iter().map(|(a, _)| a.len()).sum());
        let mut asks = HashMap::with_capacity(counted.iter().map(|(_, a)| a.len()).sum());
        for (counted_activity, counted_asks) in counted {
            activity.extend(counted_activity);
            asks.extend(counted_asks);
        }
        (activity, asks)
    }

    /// The newest record that changed `id`, anything under it, or where
    /// it hangs (a move touches all it carries), as the log stands: what a view
    /// of its thread is drawn from moves only when this does. Zero for one
    /// nothing touched.
    pub fn touched(&self, id: MessageId) -> ChatSeq {
        self.touched.get(&id).copied().unwrap_or_default()
    }

    /// Every message a record after `cursor` touched ([`Self::touched`]),
    /// each once: what a reader that kept what it drew from the log
    /// through `cursor` reads again.
    pub fn touched_since(&self, cursor: ChatSeq) -> impl Iterator<Item = MessageId> + '_ {
        let after = (cursor, MessageId(ChatSeq(u64::MAX)));
        self.by_touch
            .range((Bound::Excluded(after), Bound::Unbounded))
            .map(|&(_, id)| id)
    }

    /// Notes that `seq` changed `id`, and so everything above it.
    fn touch(&mut self, id: MessageId, seq: ChatSeq) {
        let mut at = Some(id);
        while let Some(id) = at {
            let was = self.touched.insert(id, seq);
            if was == Some(seq) {
                // Above here was noted already.
                break;
            }
            if let Some(was) = was {
                self.by_touch.remove(&(was, id));
            }
            self.by_touch.insert((seq, id));
            at = self.messages.get(&id).and_then(|message| message.parent);
        }
    }

    pub fn set_work(&mut self, work: Vec<(MessageId, ThreadWork)>) {
        self.work = work.into_iter().collect();
    }

    /// The forest the client's copy kept ([`crate::cache`]), read through
    /// `head`: every message as it stands, the facts of each message that
    /// has any, each agent's joins and what each label binds. What the
    /// fold keeps beside them is made from them, so it is the forest the
    /// log they came from folds to.
    pub(crate) fn from_heads(
        head: ChatSeq,
        mail: impl IntoIterator<Item = (MessageId, Message)>,
        facts: impl IntoIterator<Item = (MessageId, Facts)>,
        joins: impl IntoIterator<Item = (AgentId, Joins)>,
        labels: impl IntoIterator<Item = (LabelName, LabelBinding)>,
    ) -> Self {
        let mut chat = HostChat {
            head,
            messages: mail.into_iter().collect(),
            labels: labels.into_iter().collect(),
            ..HostChat::default()
        };
        // An expired flash that nothing hangs under is let go, as telling
        // the log lets it go; a copy an older build wrote still holds them.
        loop {
            let under: HashSet<MessageId> = chat
                .messages
                .values()
                .filter_map(|mail| mail.parent)
                .collect();
            let held = chat.messages.len();
            chat.messages
                .retain(|id, mail| !expired(mail) || under.contains(id));
            if chat.messages.len() == held {
                break;
            }
        }
        // In order of their ids, which is the order each parent keeps.
        for (id, mail) in &chat.messages {
            chat.children.entry(mail.parent).or_default().push(*id);
        }
        for (id, facts) in facts {
            let Facts {
                name,
                labels,
                members,
                canvas,
            } = facts;
            if let Some(name) = name {
                chat.names.insert(id, name);
            }
            if let Some(canvas) = canvas {
                chat.canvases.insert(id, canvas);
            }
            if !labels.is_empty() {
                chat.tags.insert(id, labels);
            }
            for (agent, joined) in members {
                chat.members.insert((id, agent), joined);
            }
        }
        for (agent, Joins { first, joined }) in joins {
            chat.first_joined.insert(agent, first);
            chat.joins.insert(agent, joined);
        }
        chat.text = chat.text_of_all();
        (chat.activity, chat.asks) = chat.activity_of_all();
        let ids: Vec<MessageId> = chat.messages.keys().copied().collect();
        chat.touched = ids.iter().map(|&id| (id, head)).collect();
        chat.by_touch = ids.iter().map(|&id| (head, id)).collect();
        chat
    }

    /// The forest as it reads, whatever touched it when: what a forest
    /// read from the copy is to equal.
    #[cfg(test)]
    pub(crate) fn untouched(mut self) -> Self {
        self.touched.clear();
        self.by_touch.clear();
        self
    }

    /// What the log says of `id` beyond its words ([`Facts`]).
    pub(crate) fn facts(&self, id: MessageId) -> Facts {
        Facts {
            name: self.names.get(&id).cloned(),
            labels: self.tags.get(&id).cloned().unwrap_or_default(),
            members: self
                .members
                .range((id, AgentId::MIN)..=(id, AgentId::MAX))
                .map(|(&(_, agent), &joined)| (agent, joined))
                .collect(),
            canvas: self.canvases.get(&id).copied(),
        }
    }

    /// The thread's canvas, if it has one (`chat.Canvas`).
    pub fn canvas(&self, thread: MessageId) -> Option<ThreadCanvas> {
        self.canvases.get(&thread).copied()
    }

    /// The threads `agent` joined, if it joined any.
    pub(crate) fn joins_of(&self, agent: AgentId) -> Option<Joins> {
        Some(Joins {
            first: *self.first_joined.get(&agent)?,
            joined: self.joins.get(&agent).cloned().unwrap_or_default(),
        })
    }

    /// First post order chooses a flash, even if an earlier one was edited.
    pub(crate) fn latest_flash(&self, thread: MessageId) -> Option<&Message> {
        let flash = self.activity.get(&thread)?.flashes.last()?;
        self.message(*flash)
    }

    /// The status words, at most [`STATUS_BYTES`], and the latest time the
    /// project wrote to this thread. A new user idea can change the status to
    /// `working` without changing when the project last wrote. A cause
    /// outside the work, `stuck`, `allowance empty` or `interrupted`, is
    /// said before all.
    pub fn thread_activity(&self, thread: MessageId) -> (Option<String>, Option<UnixMs>) {
        let work = self.work.get(&thread);
        let activity = self.activity.get(&thread);
        if let Some(
            blocked @ (ThreadWork::Stuck { .. }
            | ThreadWork::AllowanceEmpty { .. }
            | ThreadWork::Interrupted { .. }),
        ) = work
        {
            let written = activity.and_then(|activity| activity.written.last());
            return (Some(blocked.words().to_owned()), written.map(|(at, _)| *at));
        }
        let Some(activity) = activity else {
            return (None, None);
        };
        let latest = self.message_of(activity.said.last().map(|(_, id)| *id));
        let latest_user = self.message_of(activity.user.last().map(|(_, id)| *id));
        let words = if let Some(flash) = self.latest_flash(thread) {
            Some(flash.headline_within(STATUS_BYTES))
        } else if work == Some(&ThreadWork::Working)
            && latest_user
                .is_some_and(|user| latest.is_none_or(|mail| mail.version().0 < user.id.0))
        {
            Some("working".into())
        } else {
            latest.map(|mail| mail.headline_within(STATUS_BYTES))
        };
        (words, activity.written.last().map(|(at, _)| *at))
    }

    /// Adds `id`'s part to the activity of its own thread and of the one it
    /// hangs under, as it is now, or takes it away: a record that changes
    /// it takes away what it was and adds what it is.
    fn count_activity(&mut self, id: MessageId, add: bool) {
        let Some(mail) = self.messages.get(&id) else {
            return;
        };
        let part = Part::of(mail);
        if part == Part::default() {
            return;
        }
        for (thread, under) in
            std::iter::once((id, false)).chain(mail.parent.map(|parent| (parent, true)))
        {
            let activity = self.activity.entry(thread).or_default();
            activity.count(id, under, part, add);
            if *activity == Activity::default() {
                self.activity.remove(&thread);
            }
        }
        if let Some(parent) = mail.parent {
            let asks = self.asks.entry(parent).or_default();
            asks.count(id, part, add);
            if *asks == Asks::default() {
                self.asks.remove(&parent);
            }
        }
    }

    /// What the mail right under `thread` asks of the user.
    pub(crate) fn asks(&self, thread: MessageId) -> Option<&Asks> {
        self.asks.get(&thread)
    }

    fn message_of(&self, id: Option<MessageId>) -> Option<&Message> {
        id.and_then(|id| self.message(id))
    }

    /// The opening mail and its immediate replies are shown in a thread.
    pub fn reading_order(&self, thread: MessageId) -> impl Iterator<Item = &Message> + Clone {
        std::iter::once(thread)
            .chain(self.children(Some(thread)).iter().copied())
            .filter_map(|id| self.message(id))
    }

    /// Every message with mail under it.
    pub(crate) fn parents(&self) -> impl Iterator<Item = MessageId> + '_ {
        self.children
            .iter()
            .filter(|(_, children)| !children.is_empty())
            .filter_map(|(parent, _)| *parent)
    }

    /// Whether `id` is a root: the roots are kept in log order, which is
    /// the order of their ids.
    pub fn is_root(&self, id: MessageId) -> bool {
        self.children(None).binary_search(&id).is_ok()
    }

    pub fn work(&self, thread: MessageId) -> Option<ThreadWork> {
        self.work.get(&thread).cloned()
    }

    /// How many threads on the host are stuck on each provider's model,
    /// as the host last said, by provider.
    pub fn stuck(&self) -> BTreeMap<&str, usize> {
        let mut stuck = BTreeMap::new();
        for work in self.work.values() {
            if let ThreadWork::Stuck { provider, .. } = work {
                *stuck.entry(provider.as_str()).or_default() += 1;
            }
        }
        stuck
    }

    /// Every thread with work, as the host last said ([`Self::set_work`]
    /// says it whole and touches nothing): a reader keeps the last it saw
    /// to find what moved.
    pub fn works(&self) -> impl Iterator<Item = (MessageId, ThreadWork)> + '_ {
        self.work
            .iter()
            .map(|(&thread, work)| (thread, work.clone()))
    }

    /// What each of the host's labels binds, by name.
    pub fn labels(&self) -> impl Iterator<Item = (&LabelName, &LabelBinding)> {
        self.labels.iter()
    }

    /// What the label called `name` binds, while the host has one.
    pub fn binding(&self, name: &LabelName) -> Option<&LabelBinding> {
        self.labels.get(name)
    }

    /// The labels `thread` carries: its root's, so a tangent and every
    /// message in a thread read the thread's.
    pub fn labels_of(&self, thread: MessageId) -> &[LabelName] {
        self.tags
            .get(&self.root_of(thread))
            .map_or(&[], Vec::as_slice)
    }

    /// The label whose standing agent is `agent`, while one binds it.
    pub fn swarm_of(&self, agent: AgentId) -> Option<&LabelName> {
        self.labels
            .iter()
            .find(|(_, binding)| **binding == LabelBinding::Swarm(agent))
            .map(|(name, _)| name)
    }

    /// Whether `id` is a thread: a root that is not deleted and not the
    /// container of agent mail.
    pub fn is_thread(&self, id: MessageId) -> bool {
        self.message(id).is_some_and(|root| {
            root.parent.is_none() && root.revision != Revision::Deleted && !self.agent_only(id)
        })
    }

    /// Every thread, oldest first ([`Self::is_thread`]).
    pub fn threads(&self) -> impl Iterator<Item = MessageId> + '_ {
        self.roots()
            .iter()
            .copied()
            .filter(|root| self.is_thread(*root))
    }

    /// What the user does not see: one agent's words to another, and the
    /// root that holds agent mail in no thread, which is posted so.
    pub fn agent_only(&self, id: MessageId) -> bool {
        self.message(id)
            .is_some_and(|mail| matches!(mail.voice, Voice::ToAgent(_)))
    }

    pub fn message(&self, id: MessageId) -> Option<&Message> {
        self.messages.get(&id)
    }

    pub fn messages(&self) -> impl Iterator<Item = &Message> {
        self.messages.values()
    }

    /// The messages under `parent` in log order; the roots for `None`.
    pub fn children(&self, parent: Option<MessageId>) -> &[MessageId] {
        self.children
            .get(&parent)
            .map_or(&[], |children| children.as_slice())
    }

    /// The words of every message the user reads, for `Places` to search.
    pub fn text(&self) -> &rho_places::TextIndex<MessageId> {
        &self.text
    }

    pub fn roots(&self) -> &[MessageId] {
        self.children(None)
    }

    /// The thread a message belongs to: the root above it, which a card
    /// of the thread's own words is, whatever tangent it hangs in.
    pub fn thread_of(&self, id: MessageId) -> MessageId {
        self.root_of(id)
    }

    /// The screen that reads a mail: the thread or tangent it is in, its
    /// parent; a root reads in itself.
    pub fn subthread_of(&self, id: MessageId) -> MessageId {
        self.messages
            .get(&id)
            .and_then(|message| message.parent)
            .unwrap_or(id)
    }

    /// The root above a message, or the message when it is one.
    pub fn root_of(&self, id: MessageId) -> MessageId {
        let mut cursor = id;
        while let Some(parent) = self
            .messages
            .get(&cursor)
            .and_then(|message| message.parent)
        {
            cursor = parent;
        }
        cursor
    }

    /// Whether `thread` is `message` or above it.
    fn is_above_or_self(&self, message: MessageId, thread: Option<MessageId>) -> bool {
        let mut cursor = thread;
        while let Some(at) = cursor {
            if at == message {
                return true;
            }
            cursor = self.messages.get(&at).and_then(|found| found.parent);
        }
        false
    }

    /// A thread's name: as named, else the [`subject`] of its opening
    /// words. A root opens with its own message, as an agent's brief to
    /// the agent it made does; a tangent hangs under a message written
    /// before it and opens with the first written under that, and is
    /// called by that message's own words only while nothing is.
    pub fn name(&self, id: MessageId) -> Option<String> {
        if let Some(name) = self.names.get(&id) {
            return Some(name.clone());
        }
        let message = self.messages.get(&id)?;
        let tangent = message.parent.is_some() && !matches!(message.voice, Voice::ToAgent(_));
        let opening = tangent.then(|| {
            (self.children(Some(id)).iter())
                .filter_map(|child| self.messages.get(child))
                .find(|mail| mail.voice != Voice::Flash && counts(mail))
        });
        Some(subject(opening.flatten().unwrap_or(message)))
    }

    /// The name of the thread a tangent hangs in, the one whose screen
    /// reads the message it hangs under: `None` for a root, and for an
    /// agent's brief, which opens a thread of its own.
    pub fn tangent_of(&self, id: MessageId) -> Option<String> {
        let message = self.messages.get(&id)?;
        let parent = message
            .parent
            .filter(|_| !matches!(message.voice, Voice::ToAgent(_)))?;
        self.name(parent)
    }

    pub fn thread(&self, id: MessageId) -> Option<Thread> {
        self.messages.get(&id)?;
        let mut path = Vec::new();
        let mut cursor = Some(id);
        while let Some(at) = cursor {
            path.push((at, self.name(at).unwrap_or_default()));
            cursor = self.messages.get(&at).and_then(|message| message.parent);
        }
        path.reverse();
        Some(Thread {
            id,
            name: self.name(id).unwrap_or_default(),
            path,
            members: self.members_under(Some(id)),
        })
    }

    /// The `failed` stop of a start the host refused at the top of
    /// `thread`, while no agent took the thread up since: the newest, which
    /// a reply answers to start the thread again. A stop a logged retry
    /// answered is no longer one: that retry runs, and a reply while it
    /// does goes to the thread, which its agents read once it starts.
    pub fn failed_start(&self, thread: MessageId) -> Option<MessageId> {
        if !self.members_under(Some(thread)).is_empty() {
            return None;
        }
        let children = self.children(Some(thread));
        let stop = children.iter().rev().copied().find(|id| {
            self.messages.get(id).is_some_and(|mail| {
                mail.from == rho_agent_types::Address::StartFailed && counts(mail)
            })
        })?;
        let retried = children.iter().any(|id| {
            self.messages
                .get(id)
                .is_some_and(|mail| mail.retry_of == Some(stop))
        });
        (!retried).then_some(stop)
    }

    /// Whom a message under `parent` reaches by membership: for each agent
    /// with a record at `parent` or above, the nearest decides.
    pub fn members_under(&self, parent: Option<MessageId>) -> Vec<AgentId> {
        let mut decided: BTreeMap<AgentId, bool> = BTreeMap::new();
        let mut cursor = parent;
        while let Some(thread) = cursor {
            for ((_, agent), joined) in self
                .members
                .range((thread, AgentId::MIN)..=(thread, AgentId::MAX))
            {
                decided.entry(*agent).or_insert(*joined);
            }
            cursor = self
                .messages
                .get(&thread)
                .and_then(|message| message.parent);
        }
        decided
            .into_iter()
            .filter_map(|(agent, joined)| joined.then_some(agent))
            .collect()
    }

    /// Every agent that joined a thread, with the first it joined: its
    /// own thread.
    pub fn agent_threads(&self) -> impl Iterator<Item = (AgentId, MessageId)> + '_ {
        self.first_joined
            .iter()
            .map(|(agent, thread)| (*agent, *thread))
    }

    /// The thread an agent is the agent of: the card of the first thread
    /// it joined.
    pub fn agent_thread(&self, agent: AgentId) -> Option<MessageId> {
        self.first_joined
            .get(&agent)
            .map(|joined| self.thread_of(*joined))
    }

    /// The thread the user meets an agent in now: of the threads it
    /// joined, the one it joined last that the user is dealt, read as the
    /// thread its words show in. A thread only agents see, such as a root
    /// a tool opened to wake it (`rho debug send-message`) or another
    /// agent's brief, never hides the user's thread behind it. An agent
    /// that joined only those has none.
    pub fn working_thread(&self, agent: AgentId) -> Option<MessageId> {
        self.joins
            .get(&agent)?
            .iter()
            .rev()
            .map(|joined| self.thread_of(*joined))
            .find(|thread| !self.agent_only(*thread))
    }

    /// The thread the user meets `agent` in: the thread it works in, or,
    /// for an agent another agent made and briefed in their own words, the
    /// thread of the agent that made it (`parent`), and so on up.
    pub fn meeting_thread(
        &self,
        mut agent: AgentId,
        parent: impl Fn(AgentId) -> Option<AgentId>,
    ) -> Option<MessageId> {
        let mut asked = std::collections::BTreeSet::new();
        while asked.insert(agent) {
            if let Some(thread) = self.working_thread(agent) {
                return Some(thread);
            }
            agent = parent(agent)?;
        }
        None
    }

    /// The newest words in a thread or under it, the thread's own mail
    /// included.
    pub fn newest_in(&self, thread: MessageId) -> Option<(ChatSeq, UnixMs)> {
        let mut newest = self.message(thread).map(Message::version);
        let mut stack = vec![thread];
        while let Some(at) = stack.pop() {
            for &child in self.children(Some(at)) {
                if let Some(message) = self.message(child) {
                    newest = newest.max(Some(message.version()));
                    stack.push(child);
                }
            }
        }
        newest
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{AgentIdDomain, ContentPart};

    use super::*;

    /// Until it is named, a thread is called by its opening's first line
    /// after the `:tokens` the user led it with; an agent's words, and an
    /// opening of tokens alone, are called as written.
    #[test]
    fn an_unnamed_thread_is_called_by_its_words_after_the_leading_tokens() {
        let mut log = HostChat::default();
        log.tell(&posted(
            1,
            None,
            Address::User,
            ":rho :repo git@github.com:org/tide.git\nfix the :flaky clock\nmore",
        ));
        log.tell(&posted(2, None, Address::User, ":rho :model sol-high"));
        log.tell(&posted(
            3,
            None,
            Address::Agent(agent(3)),
            ":note the deploy",
        ));
        log.tell(&posted(4, None, Address::User, "Note: 12:30 :rho"));
        assert_eq!(log.name(id(1)).unwrap(), "fix the :flaky clock");
        assert_eq!(log.name(id(2)).unwrap(), ":rho :model sol-high");
        assert_eq!(log.name(id(3)).unwrap(), ":note the deploy");
        assert_eq!(log.name(id(4)).unwrap(), "Note: 12:30 :rho");
        log.tell(&record(
            5,
            ChatEvent::Named {
                thread: id(1),
                name: "Clock".into(),
            },
        ));
        assert_eq!(log.name(id(1)).unwrap(), "Clock");
    }

    #[test]
    fn a_long_first_line_is_cut_in_the_status_but_not_in_the_name() {
        let long = "log ".repeat(STATUS_BYTES);
        let mut log = HostChat::default();
        log.tell(&posted(1, None, Address::User, "project"));
        log.tell(&posted(2, Some(1), Address::User, &long));
        log.tell(&posted(3, Some(2), Address::Agent(agent(3)), &long));
        log.tell(&voiced(
            posted(4, Some(2), Address::Agent(agent(3)), &long),
            Voice::Flash,
        ));
        let cut = log.thread_activity(id(2)).0.unwrap();
        assert_eq!(cut, long[..STATUS_BYTES - 1]);
        assert_eq!(log.name(id(2)).unwrap(), long.trim_end());
        log.tell(&record(5, ChatEvent::Deleted { message: id(4) }));
        assert_eq!(log.thread_activity(id(2)).0.unwrap(), cut);
    }

    #[test]
    fn thread_row_prefers_the_newest_flash_then_falls_back_after_its_tombstone() {
        let mut log = HostChat::default();
        log.tell(&posted(1, None, Address::User, "project"));
        log.tell(&posted(2, Some(1), Address::User, "idea"));
        let project_words = |seq, words, voice| {
            voiced(posted(seq, Some(2), Address::Agent(agent(3)), words), voice)
        };
        log.tell(&project_words(3, "First update", Voice::Flash));
        log.tell(&project_words(4, "Second update", Voice::Flash));
        log.tell(&project_words(5, "A later kept result", Voice::Message));
        log.tell(&record(
            6,
            ChatEvent::Edited {
                message: id(3),
                content: vec![ContentPart::Text {
                    text: "First update is edited".into(),
                }],
            },
        ));
        assert_eq!(log.latest_flash(id(2)).unwrap().id, id(4));
        assert_eq!(
            log.thread_activity(id(2)).0.as_deref(),
            Some("Second update")
        );
        log.tell(&record(7, ChatEvent::Deleted { message: id(4) }));
        assert_eq!(
            log.thread_activity(id(2)).0.as_deref(),
            Some("First update is edited")
        );
        log.tell(&record(8, ChatEvent::Deleted { message: id(3) }));
        assert!(log.latest_flash(id(2)).is_none());
        assert_eq!(
            log.thread_activity(id(2)).0.as_deref(),
            Some("A later kept result")
        );
    }

    /// The status a thread's mail says, read from all of it as
    /// `thread_activity` read it before it was kept.
    fn scanned_activity(log: &HostChat, thread: MessageId) -> (Option<String>, Option<UnixMs>) {
        let mut latest = None;
        let mut latest_user = None;
        let mut project_at = None;
        for mail in log.reading_order(thread).filter(|mail| counts(mail)) {
            if mail.from == Address::User {
                latest_user = Some(mail);
            } else if mail.to_user() {
                project_at = project_at.max(Some(mail.version().1));
                if latest.is_none_or(|old: &Message| old.version().0 < mail.version().0) {
                    latest = Some(mail);
                }
            }
        }
        let flash = log
            .reading_order(thread)
            .filter(|mail| mail.flash_deadline().is_some())
            .max_by_key(|mail| mail.id);
        let work = log.work.get(&thread);
        let words = if let Some(
            blocked @ (ThreadWork::Stuck { .. }
            | ThreadWork::AllowanceEmpty { .. }
            | ThreadWork::Interrupted { .. }),
        ) = work
        {
            Some(blocked.words().to_owned())
        } else if let Some(flash) = flash {
            Some(flash.headline_within(STATUS_BYTES))
        } else if work == Some(&ThreadWork::Working)
            && latest_user
                .is_some_and(|user| latest.is_none_or(|mail| mail.version().0 < user.id.0))
        {
            Some("working".into())
        } else {
            latest.map(|mail| mail.headline_within(STATUS_BYTES))
        };
        (words, project_at)
    }

    /// Each thread's status, kept as each record comes, is what reading
    /// all its mail says, after every kind of record that can change it.
    #[test]
    fn a_kept_thread_status_is_what_its_mail_says_after_each_record() {
        let mut log = HostChat::default();
        let (a, b) = (agent(1), agent(2));
        let words = |text: &str| vec![ContentPart::Text { text: text.into() }];
        let records = vec![
            posted(1, None, Address::User, "project"),
            posted(2, Some(1), Address::User, "a thread"),
            posted(3, Some(2), Address::Agent(a), "first answer"),
            posted(4, Some(2), Address::User, "a reply"),
            voiced(
                posted(5, Some(2), Address::Agent(a), "to b"),
                Voice::ToAgent(b),
            ),
            posted(6, Some(2), Address::Agent(b), "second answer"),
            // An old edit: words only, the same version.
            record(
                7,
                ChatEvent::Edited {
                    message: id(3),
                    content: words("first, edited"),
                },
            ),
            // A revision: newer than the second answer, and by b now.
            record(
                8,
                ChatEvent::Revised {
                    message: id(3),
                    author: b,
                    content: words("first, revised"),
                },
            ),
            voiced(
                posted(9, Some(2), Address::Agent(a), "a flash"),
                Voice::Flash,
            ),
            record(
                10,
                ChatEvent::TakenBack {
                    message: id(3),
                    version: ChatSeq(8),
                    author: b,
                },
            ),
            record(11, ChatEvent::Deleted { message: id(9) }),
            record(
                12,
                ChatEvent::Recovered {
                    message: id(3),
                    content: words("first, back"),
                },
            ),
            posted(13, Some(1), Address::User, "another thread"),
            posted(14, Some(13), Address::Agent(a), "its answer"),
            // The second answer moves to the other thread, then the user's
            // reply does, the other's answer comes back, and a deletion in
            // the thread they left.
            record(
                15,
                ChatEvent::Reparented {
                    message: id(6),
                    parent: Some(id(13)),
                },
            ),
            record(
                16,
                ChatEvent::Reparented {
                    message: id(4),
                    parent: Some(id(13)),
                },
            ),
            // The other thread's answer, its latest word, moves back.
            record(
                17,
                ChatEvent::Reparented {
                    message: id(14),
                    parent: Some(id(2)),
                },
            ),
            record(18, ChatEvent::Deleted { message: id(3) }),
            posted(19, Some(13), Address::User, "last word"),
        ];
        for record in records {
            let seq = record.seq;
            log.tell(&record);
            log.set_work(vec![
                (id(2), ThreadWork::Working),
                (id(13), ThreadWork::Working),
                (
                    id(4),
                    ThreadWork::Stuck {
                        provider: "gpt".into(),
                        trouble: rho_agent_types::ModelTrouble::Unreachable,
                        since: UnixMs(1),
                    },
                ),
                (
                    id(6),
                    ThreadWork::AllowanceEmpty {
                        account: "work".into(),
                        since: UnixMs(1),
                    },
                ),
                (id(14), ThreadWork::Interrupted { since: UnixMs(1) }),
            ]);
            for thread in [1, 2, 3, 4, 6, 13, 14] {
                assert_eq!(
                    log.thread_activity(id(thread)),
                    scanned_activity(&log, id(thread)),
                    "thread {thread} after record {}",
                    seq.0
                );
            }
        }
        // The checks saw something: the thread's newest project words.
        assert_eq!(log.thread_activity(id(13)).0.as_deref(), Some("working"));
        assert_eq!(log.thread_activity(id(4)).0.as_deref(), Some("stuck"));
        assert_eq!(
            log.thread_activity(id(6)).0.as_deref(),
            Some("allowance empty")
        );
        assert_eq!(
            log.thread_activity(id(14)).0.as_deref(),
            Some("interrupted")
        );
    }

    /// Folding a log costs what each record changes: flashes posted and
    /// deleted by the thousand in a big thread, under a project with
    /// threads of its own, fold in a moment. Reading a thread's whole mail
    /// again on each deletion took most of a minute.
    #[test]
    fn many_deletions_in_big_threads_fold_in_a_moment() {
        let flashes: u64 = 20_000;
        let mut log = HostChat::default();
        log.tell(&posted(1, None, Address::User, "project"));
        let threads = [3, 4, 5];
        for thread in threads {
            log.tell(&posted(thread, Some(1), Address::User, "idea"));
        }
        let start = std::time::Instant::now();
        let mut seq = 10;
        for (at, thread) in (0..flashes).zip(threads.into_iter().cycle()) {
            let flash = posted(seq + at, Some(thread), Address::Agent(agent(3)), "flash");
            log.tell(&voiced(flash, Voice::Flash));
        }
        seq += flashes;
        for at in 0..flashes {
            log.tell(&record(
                seq + at,
                ChatEvent::Deleted {
                    message: id(10 + at),
                },
            ));
        }
        let took = start.elapsed();
        for thread in [1].into_iter().chain(threads) {
            assert_eq!(
                log.thread_activity(id(thread)),
                scanned_activity(&log, id(thread))
            );
        }
        assert!(
            took < std::time::Duration::from_secs(10),
            "{} records took {took:?}",
            2 * flashes
        );
    }

    /// A flash the host deleted goes from the fold once nothing hangs
    /// under it, and a reader still learns it went; a deleted message that
    /// is no flash stays, as does a flash with a reply under it until the
    /// reply moves away.
    #[test]
    fn a_deleted_flash_goes_once_nothing_hangs_under_it() {
        let mut log = HostChat::default();
        log.tell(&posted(1, None, Address::User, "project"));
        log.tell(&posted(3, Some(1), Address::User, "idea"));
        let agent = Address::Agent(agent(3));
        log.tell(&posted(10, Some(3), agent, "on it"));
        for flash in [11, 12, 14] {
            log.tell(&voiced(
                posted(flash, Some(3), agent, "flash"),
                Voice::Flash,
            ));
        }
        log.tell(&posted(15, Some(3), agent, "said and taken away"));
        log.tell(&posted(16, Some(12), Address::User, "about that flash"));
        let read = log.head;
        for (seq, gone) in [(20, 11), (21, 12), (22, 14), (23, 15)] {
            log.tell(&record(seq, ChatEvent::Deleted { message: id(gone) }));
        }
        assert_eq!(log.children(Some(id(3))), [id(10), id(12), id(15)]);
        assert!(log.message(id(11)).is_none() && log.message(id(14)).is_none());
        let touched: BTreeSet<MessageId> = log.touched_since(read).collect();
        assert!(
            touched.contains(&id(11)) && touched.contains(&id(14)),
            "{touched:?}"
        );
        log.tell(&record(
            24,
            ChatEvent::Reparented {
                message: id(16),
                parent: Some(id(3)),
            },
        ));
        assert_eq!(log.children(Some(id(3))), [id(10), id(15), id(16)]);
        assert!(log.message(id(12)).is_none());
    }

    #[test]
    fn text_projection_follows_edits_deletion_and_moves_into_or_out_of_private_roots() {
        let mut log = HostChat::default();
        log.tell(&posted(1, None, Address::User, "visible project"));
        log.tell(&posted(
            2,
            Some(1),
            Address::Agent(agent(3)),
            "Clock report",
        ));
        log.tell(&posted(3, Some(2), Address::User, "loose winding"));
        log.tell(&voiced(
            posted(4, None, Address::Agent(agent(3)), "private root"),
            Voice::ToAgent(agent(7)),
        ));
        assert_eq!(log.text.body(&id(1)), Some("visible project"));
        assert_eq!(log.text.body(&id(2)), Some("Clock report"));
        assert_eq!(log.text.body(&id(3)), Some("loose winding"));
        assert_eq!(log.text.body(&id(4)), None);

        log.tell(&record(
            5,
            ChatEvent::Reparented {
                message: id(2),
                parent: Some(id(4)),
            },
        ));
        assert!(!log.text.contains(&id(2)));
        assert!(!log.text.contains(&id(3)));
        log.tell(&record(
            6,
            ChatEvent::Edited {
                message: id(3),
                content: vec![ContentPart::Text {
                    text: "wind restored".into(),
                }],
            },
        ));
        assert!(!log.text.contains(&id(3)));
        log.tell(&record(
            7,
            ChatEvent::Reparented {
                message: id(2),
                parent: Some(id(1)),
            },
        ));
        assert_eq!(log.text.body(&id(3)), Some("wind restored"));
        log.tell(&record(8, ChatEvent::Deleted { message: id(3) }));
        assert!(!log.text.contains(&id(3)));
    }

    #[test]
    fn a_human_idea_is_catalogued_but_one_agents_words_to_another_are_not() {
        let mut log = HostChat::default();
        log.tell(&posted(1, None, Address::User, "tide"));
        log.tell(&posted(2, Some(1), Address::User, "Measure clock jitter."));
        log.tell(&posted(
            3,
            Some(1),
            Address::User,
            "Inspect tide B for drift.",
        ));
        log.tell(&voiced(
            posted(
                4,
                Some(1),
                Address::Agent(agent(3)),
                "Private clock comparison.",
            ),
            Voice::ToAgent(agent(7)),
        ));
        assert_eq!(log.text.body(&id(2)), Some("Measure clock jitter."));
        assert!(
            !log.agent_only(id(3)),
            "the subject must be findable by name"
        );
        assert_eq!(log.text.body(&id(3)), Some("Inspect tide B for drift."));
        assert!(log.agent_only(id(4)));
        assert_eq!(log.text.body(&id(4)), None);
    }

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &AgentIdDomain(0)).unwrap()
    }

    fn id(n: u64) -> MessageId {
        MessageId(ChatSeq(n))
    }

    fn record(seq: u64, event: ChatEvent) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq),
            event,
        }
    }

    fn posted(seq: u64, parent: Option<u64>, from: Address, text: &str) -> ChatRecord {
        record(
            seq,
            ChatEvent::Posted {
                parent: parent.map(id),
                retry_of: None,
                thread_reply: None,
                from,
                voice: Voice::Message,
                content: vec![ContentPart::Text { text: text.into() }],
            },
        )
    }

    fn voiced(mut record: ChatRecord, voice: Voice) -> ChatRecord {
        let ChatEvent::Posted { voice: told, .. } = &mut record.event else {
            unreachable!("only a post has a voice")
        };
        *told = voice;
        record
    }

    fn label(name: &str) -> LabelName {
        LabelName::parse(name).unwrap()
    }

    fn tagged(seq: u64, thread: u64, labels: &[&str]) -> ChatRecord {
        record(
            seq,
            ChatEvent::Tagged {
                thread: id(thread),
                labels: labels.iter().map(|name| label(name)).collect(),
            },
        )
    }

    /// A canvas names the record that set its source, a later one moves
    /// the version on, none takes it away, and the client's copy keeps
    /// it as the log left it.
    #[test]
    fn a_canvas_is_the_latest_record_that_set_it() {
        let canvas = |seq, thread, by: Option<u64>| {
            record(
                seq,
                ChatEvent::Canvas {
                    thread: id(thread),
                    agent: by.map(agent),
                },
            )
        };
        let mut log = HostChat::default();
        log.tell(&posted(1, None, Address::User, "one"));
        log.tell(&posted(2, None, Address::User, "two"));
        log.tell(&canvas(3, 1, Some(7)));
        log.tell(&canvas(4, 2, Some(8)));
        log.tell(&canvas(5, 1, Some(9)));
        assert_eq!(
            log.canvas(id(1)),
            Some(ThreadCanvas {
                agent: agent(9),
                version: ChatSeq(5),
            })
        );
        assert_eq!(log.touched(id(1)), ChatSeq(5));
        let copied = |log: &HostChat| {
            HostChat::from_heads(
                log.head,
                [1, 2].map(|n| (id(n), log.message(id(n)).unwrap().clone())),
                [1, 2].map(|n| (id(n), log.facts(id(n)))),
                [],
                [],
            )
        };
        assert_eq!(copied(&log).canvas(id(2)), log.canvas(id(2)));
        log.tell(&canvas(6, 2, None));
        assert_eq!(log.canvas(id(2)), None);
        assert_eq!(copied(&log).canvas(id(2)), None);
        assert_eq!(
            log.canvas(id(1)).map(|canvas| canvas.version),
            Some(ChatSeq(5))
        );
        // A canvas on no message the log holds changes nothing.
        log.tell(&canvas(7, 99, Some(7)));
        assert_eq!(log.canvas(id(99)), None);
    }

    #[test]
    fn a_record_touches_its_message_and_everything_above_it_only() {
        let mut log = HostChat::default();
        // Two threads: 1 with 2 under it and 3 under 2, and 4 alone.
        log.tell(&posted(1, None, Address::User, "one"));
        log.tell(&posted(2, Some(1), Address::User, "two"));
        log.tell(&posted(3, Some(2), Address::User, "three"));
        log.tell(&posted(4, None, Address::User, "four"));
        let touched = |log: &HostChat| [1, 2, 3, 4].map(|n| log.touched(id(n)).0);
        let since = |log: &HostChat, cursor| {
            log.touched_since(ChatSeq(cursor))
                .map(|id| id.0.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(touched(&log), [3, 3, 3, 4]);
        // An edit deep down: its whole line up, not the other thread.
        log.tell(&record(
            5,
            ChatEvent::Edited {
                message: id(3),
                content: vec![ContentPart::Text { text: "3'".into() }],
            },
        ));
        assert_eq!(touched(&log), [5, 5, 5, 4]);
        assert_eq!(since(&log, 4), [1, 2, 3]);
        // A name on the middle one: it and above, not what is under it.
        log.tell(&record(
            6,
            ChatEvent::Named {
                thread: id(2),
                name: "middle".into(),
            },
        ));
        assert_eq!(touched(&log), [6, 6, 5, 4]);
        // Since before the edit: 3 as the edit left it, then 1 and 2 again.
        assert_eq!(since(&log, 4), [3, 1, 2]);
        assert_eq!(since(&log, 6), [] as [u64; 0]);
        // 3 moves from under 2 to under 4: where it left and where it went.
        log.tell(&record(
            7,
            ChatEvent::Reparented {
                message: id(3),
                parent: Some(id(4)),
            },
        ));
        assert_eq!(touched(&log), [7, 7, 7, 7]);
        // A record that changes nothing touches nothing.
        log.tell(&record(
            8,
            ChatEvent::Reparented {
                message: id(3),
                parent: Some(id(4)),
            },
        ));
        assert_eq!(touched(&log), [7, 7, 7, 7]);
        assert_eq!(log.touched(id(9)).0, 0);
        // Each message once, at the record that touched it last.
        assert_eq!(since(&log, 0), [1, 2, 3, 4]);
        assert_eq!(since(&log, 7), [] as [u64; 0]);
        // 4 moves under 1 with 3 under it: 3 is somewhere else too, though
        // the record names only 4. 2 is not.
        log.tell(&record(
            9,
            ChatEvent::Reparented {
                message: id(4),
                parent: Some(id(1)),
            },
        ));
        assert_eq!(touched(&log), [9, 7, 9, 9]);
    }

    /// An old log as the host's migration left it: the project `rho`
    /// (1) with a thread (2) that has a tangent (3, with 4 under it), and
    /// the old container of agent mail (5, with 6 in it). The migration
    /// makes the project a label, moves the thread to a root and tags it,
    /// deletes the anchor, and moves the agent mail into a new container
    /// posted as words to an agent (11), deleting the old one. The thread
    /// is a root thread carrying the label, the tangent is still a
    /// tangent and reads its root's labels, and neither anchor nor
    /// container is a thread.
    #[test]
    fn an_old_log_after_the_hosts_migration_lists_its_threads_as_labelled_roots() {
        let (a, b) = (agent(1), agent(2));
        let mut log = HostChat::default();
        let records = vec![
            posted(1, None, Address::User, "rho"),
            record(
                2,
                ChatEvent::Project {
                    project: rho_agent_types::ProjectId(id(1)),
                    config: rho_agent_types::ProjectConfig {
                        place: rho_agent_types::ProjectPlace("~/src/rho".into()),
                        mode: rho_agent_types::ProjectMode::PerIdea,
                        runtime: rho_agent_types::RuntimeLabel::default(),
                    },
                },
            ),
            posted(3, Some(1), Address::User, "Fix the clock"),
            posted(4, Some(3), Address::Agent(a), "which clock?"),
            posted(5, None, Address::Agent(b), "agents' container"),
            posted(6, Some(5), Address::Agent(b), "a brief"),
            posted(7, Some(4), Address::User, "the second one"),
            record(
                8,
                ChatEvent::Label {
                    name: label("rho"),
                    binding: Some(LabelBinding::Dir("~/src/rho".into())),
                },
            ),
            record(
                9,
                ChatEvent::Reparented {
                    message: id(3),
                    parent: None,
                },
            ),
            tagged(10, 3, &["rho"]),
            record(11, ChatEvent::Deleted { message: id(1) }),
            voiced(posted(12, None, Address::Agent(b), ""), Voice::ToAgent(b)),
            record(
                13,
                ChatEvent::Reparented {
                    message: id(6),
                    parent: Some(id(12)),
                },
            ),
            record(14, ChatEvent::Deleted { message: id(5) }),
        ];
        for record in &records {
            log.tell(record);
        }
        assert_eq!(log.threads().collect::<Vec<_>>(), [id(3)]);
        assert_eq!(log.labels_of(id(3)), [label("rho")]);
        assert_eq!(
            log.binding(&label("rho")),
            Some(&LabelBinding::Dir("~/src/rho".into()))
        );
        // The tangent under the agent's question stays one, in the thread.
        assert_eq!(log.subthread_of(id(7)), id(4));
        assert_eq!(log.thread_of(id(7)), id(3));
        assert_eq!(log.labels_of(id(4)), [label("rho")], "its root's labels");
        assert!(!log.is_root(id(4)));
        for gone in [1, 5, 12] {
            assert!(!log.is_thread(id(gone)), "{gone} is no thread");
        }
        assert!(log.agent_only(id(12)));
        assert_eq!(log.text().body(&id(6)), None, "agent mail is not searched");
        assert_eq!(log.text().body(&id(3)), Some("Fix the clock"));
        // The legacy project event said nothing the fold keeps.
        let mut without = HostChat::default();
        for record in records.iter().filter(|record| record.seq != ChatSeq(2)) {
            without.tell(record);
        }
        without.head = log.head;
        assert_eq!(without.untouched(), log.clone().untouched());
    }

    /// A rename moves the label on every thread that carries it, keeping
    /// its place, and in the registry, and touches those threads and the
    /// tangents in them, and no other; renamed onto a label a thread
    /// already carries, the thread carries it once. A label removed comes
    /// off every thread.
    #[test]
    fn a_renamed_or_removed_label_moves_on_every_thread_that_carries_it() {
        let mut log = HostChat::default();
        log.tell(&posted(1, None, Address::User, "one"));
        log.tell(&posted(2, None, Address::User, "two"));
        log.tell(&posted(3, None, Address::User, "three"));
        log.tell(&posted(4, Some(1), Address::Agent(agent(1)), "a tangent"));
        log.tell(&posted(5, Some(4), Address::User, "in it"));
        log.tell(&record(
            6,
            ChatEvent::Label {
                name: label("rho"),
                binding: Some(LabelBinding::Repo("git@github.com:org/rho.git".into())),
            },
        ));
        log.tell(&tagged(7, 1, &["flaky", "rho", "flaky"]));
        log.tell(&tagged(8, 2, &["rho", "tide"]));
        log.tell(&tagged(9, 3, &["tide"]));
        assert_eq!(log.labels_of(id(1)), [label("flaky"), label("rho")]);
        assert_eq!(
            log.tell(&record(
                10,
                ChatEvent::LabelRenamed {
                    from: label("rho"),
                    to: label("org/rho"),
                },
            )),
            Told::Labels
        );
        assert_eq!(log.labels_of(id(1)), [label("flaky"), label("org/rho")]);
        assert_eq!(log.labels_of(id(2)), [label("org/rho"), label("tide")]);
        assert_eq!(log.labels_of(id(3)), [label("tide")]);
        assert_eq!(log.labels_of(id(5)), [label("flaky"), label("org/rho")]);
        assert_eq!(log.binding(&label("rho")), None);
        assert_eq!(
            log.binding(&label("org/rho")),
            Some(&LabelBinding::Repo("git@github.com:org/rho.git".into()))
        );
        let touched = |log: &HostChat| [1, 2, 3, 4, 5].map(|n| log.touched(id(n)).0);
        assert_eq!(touched(&log), [10, 10, 9, 10, 10]);
        // Onto a label the second thread carries already: once.
        log.tell(&record(
            11,
            ChatEvent::LabelRenamed {
                from: label("org/rho"),
                to: label("tide"),
            },
        ));
        assert_eq!(log.labels_of(id(2)), [label("tide")]);
        assert_eq!(log.labels_of(id(1)), [label("flaky"), label("tide")]);
        assert_eq!(touched(&log), [11, 11, 9, 11, 11]);
        log.tell(&record(
            12,
            ChatEvent::Label {
                name: label("tide"),
                binding: None,
            },
        ));
        assert_eq!(log.labels_of(id(1)), [label("flaky")]);
        assert_eq!(log.labels_of(id(2)), [] as [LabelName; 0]);
        assert_eq!(log.labels_of(id(3)), [] as [LabelName; 0]);
        assert_eq!(touched(&log), [12, 12, 12, 12, 12]);
        // Tagged says the labels whole: none takes them all off.
        log.tell(&tagged(13, 1, &[]));
        assert_eq!(log.labels_of(id(1)), [] as [LabelName; 0]);
        assert_eq!(log, {
            let mut bare = log.clone();
            bare.tags.clear();
            bare
        });
    }

    /// The user meets an agent in the thread it works in; an agent with no
    /// thread of its own, such as one another agent made, in its maker's,
    /// and an agent that is its own ancestor nowhere.
    #[test]
    fn an_agent_is_met_in_its_own_thread_or_its_makers() {
        let mut mail = HostChat::default();
        mail.tell(&posted(2, None, Address::User, "Fix the clock"));
        let (worker, helper, lost) = (agent(1), agent(2), agent(3));
        mail.tell(&record(
            3,
            ChatEvent::Joined {
                thread: id(2),
                agent: worker,
            },
        ));
        let parent = |agent| match agent {
            agent if agent == helper => Some(worker),
            agent if agent == lost => Some(lost),
            _ => None,
        };
        assert_eq!(mail.meeting_thread(worker, parent), Some(id(2)));
        assert_eq!(mail.meeting_thread(helper, parent), Some(id(2)));
        assert_eq!(mail.meeting_thread(lost, parent), None);
    }

    /// A forest told in order: roots, threads under them, replies, a
    /// subthread, members by the nearest record, names, and a move that
    /// takes the subtree.
    #[test]
    fn the_fold_keeps_the_forest() {
        let (a, b) = (agent(1), agent(2));
        let mut mail = HostChat::default();
        assert_eq!(
            mail.tell(&posted(1, None, Address::User, "rho")),
            Told::Posted {
                message: id(1),
                thread: id(1)
            }
        );
        assert_eq!(
            mail.tell(&posted(2, Some(1), Address::User, "Fix it\nmore")),
            Told::Posted {
                message: id(2),
                thread: id(1)
            }
        );
        assert_eq!(
            mail.tell(&record(
                3,
                ChatEvent::Joined {
                    thread: id(2),
                    agent: a
                }
            )),
            Told::Thread(id(2))
        );
        assert_eq!(
            mail.tell(&posted(4, Some(2), Address::Agent(a), "on it")),
            Told::Posted {
                message: id(4),
                thread: id(1)
            }
        );
        assert_eq!(
            mail.tell(&posted(5, Some(4), Address::User, "deeper")),
            Told::Posted {
                message: id(5),
                thread: id(1)
            }
        );
        assert_eq!(
            mail.tell(&record(
                6,
                ChatEvent::Joined {
                    thread: id(1),
                    agent: b
                }
            )),
            Told::Thread(id(1))
        );
        assert_eq!(
            mail.tell(&record(
                7,
                ChatEvent::Left {
                    thread: id(4),
                    agent: b
                }
            )),
            Told::Thread(id(4))
        );
        assert_eq!(
            mail.tell(&record(
                8,
                ChatEvent::Named {
                    thread: id(2),
                    name: "  Fixed  it ".into()
                }
            )),
            Told::Thread(id(2))
        );
        assert_eq!(
            mail.tell(&record(
                8,
                ChatEvent::Named {
                    thread: id(2),
                    name: "again".into()
                }
            )),
            Told::Nothing,
            "told once"
        );
        assert_eq!(mail.head, ChatSeq(8));

        assert_eq!(mail.roots(), [id(1)]);
        assert_eq!(mail.children(Some(id(2))), [id(4)]);
        assert_eq!(mail.thread_of(id(1)), id(1));
        assert_eq!(mail.thread_of(id(2)), id(1));
        assert_eq!(mail.thread_of(id(5)), id(1));
        assert_eq!(mail.subthread_of(id(1)), id(1));
        assert_eq!(mail.subthread_of(id(2)), id(1));
        assert_eq!(mail.subthread_of(id(4)), id(2));
        assert_eq!(mail.subthread_of(id(5)), id(4));
        assert_eq!(mail.root_of(id(5)), id(1));
        assert_eq!(mail.name(id(2)).as_deref(), Some("Fixed it"));
        // A tangent no one named is called by its opening words.
        assert_eq!(mail.name(id(4)).as_deref(), Some("deeper"));
        // A tangent hangs in the thread that reads its message, the
        // nearest above it and not the root; a root hangs in none.
        assert_eq!(mail.tangent_of(id(4)).as_deref(), Some("Fixed it"));
        assert_eq!(mail.tangent_of(id(2)).as_deref(), Some("rho"));
        assert_eq!(mail.tangent_of(id(1)), None);
        let thread = mail.thread(id(4)).unwrap();
        assert_eq!(
            thread.path,
            vec![
                (id(1), "rho".into()),
                (id(2), "Fixed it".into()),
                (id(4), "deeper".into())
            ]
        );
        assert_eq!(thread.members, [a], "b left this branch");
        assert_eq!(mail.members_under(Some(id(2))), [a, b]);
        assert_eq!(mail.members_under(Some(id(1))), [b]);
        assert_eq!(mail.newest_in(id(2)), Some((id(5).0, UnixMs(5))));

        // Under itself or its own child: nothing. Elsewhere: the subtree goes.
        assert_eq!(
            mail.tell(&record(
                9,
                ChatEvent::Reparented {
                    message: id(2),
                    parent: Some(id(5))
                }
            )),
            Told::Nothing
        );
        mail.tell(&posted(10, None, Address::User, "ops"));
        assert_eq!(
            mail.tell(&record(
                11,
                ChatEvent::Reparented {
                    message: id(4),
                    parent: Some(id(10))
                }
            )),
            Told::Moved {
                message: id(4),
                from: Some(id(2)),
                to: Some(id(10))
            }
        );
        assert_eq!(mail.children(Some(id(2))), Vec::<MessageId>::new());
        assert_eq!(mail.children(Some(id(10))), [id(4)]);
        assert_eq!(mail.root_of(id(5)), id(10));
        assert_eq!(mail.thread(id(5)).unwrap().path[0], (id(10), "ops".into()));
        assert_eq!(mail.newest_in(id(2)), Some((id(2).0, UnixMs(2))));
        assert_eq!(
            mail.tell(&record(
                12,
                ChatEvent::Reparented {
                    message: id(4),
                    parent: Some(id(10))
                }
            )),
            Told::Nothing,
            "where it is"
        );
        assert_eq!(
            mail.tell(&record(
                13,
                ChatEvent::Reparented {
                    message: id(10),
                    parent: None
                }
            )),
            Told::Nothing,
            "a root stays a root"
        );
    }
}
