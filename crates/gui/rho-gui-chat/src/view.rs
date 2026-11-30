//! What the window shows of the mail, read from the [`Mailbox`]: the
//! threads to pick from, and one thread's messages top to bottom.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use rho_agent_types::{
    Address, AgentId, ChatSeq, ContentPart, EndpointId, Message, MessageId, Revision, ThreadWork,
    UnixMs, Voice, content_text,
};
use rho_chat::mailbox::Mailbox;
use rho_chat::names::ProjectNames;
use rho_chat::outbox::OutgoingState;
use rho_chat::voices::{Said, Voiced, Voices, short_tag};
use rho_chat::{HostChat, ThreadId};
use rho_dealer::Addressed as _;
use rho_gui_content::Attached;

use crate::thread::flashes::{Flash, Fold};

/// One thread in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadRow {
    pub id: ThreadId,
    pub name: String,
    /// Its project's address: the project's name, with the host's when
    /// another host has a project of that name.
    pub project: String,
    /// When anything in it was last written: the order, never shown.
    pub latest: UnixMs,
    pub work: Option<ThreadWork>,
}

/// Every thread the user reads, newest first: the messages right under
/// each project, as `Places` listed them in rho-gui. One agent's words to
/// another and roots that are not projects are not the user's.
pub fn threads(mailbox: &Mailbox) -> Vec<ThreadRow> {
    let hosts = mailbox.hosts();
    let names = ProjectNames::new(
        hosts
            .iter()
            .filter_map(|(endpoint, _)| mailbox.chat(*endpoint)),
    );
    let mut rows = Vec::new();
    for (endpoint, alias) in &hosts {
        let Some(chat) = mailbox.chat(*endpoint) else {
            continue;
        };
        for &root in chat.roots() {
            let Some(project) = chat.project(root) else {
                continue;
            };
            let project = names.address(&project.name, alias);
            for &id in chat.children(Some(root)) {
                let Some(mail) = chat.message(id) else {
                    continue;
                };
                if mail.revision == Revision::Deleted || chat.agent_only(id) {
                    continue;
                }
                let latest = chat.newest_in(id).map_or(mail.at, |(_, at)| at);
                rows.push(ThreadRow {
                    id: ThreadId {
                        host: *endpoint,
                        message: id,
                    },
                    name: chat.name(id).unwrap_or_default(),
                    project: project.clone(),
                    latest,
                    work: chat.work(id),
                });
            }
        }
    }
    rows.sort_by(|a, b| b.latest.cmp(&a.latest).then(b.id.cmp(&a.id)));
    rows
}

/// The project the thread at `address` is in, by the name the window
/// calls it: the project at its root. A project's own thread is in
/// itself; a thread under a root that is no project is in none.
pub fn project(
    mailbox: &Mailbox,
    address: &rho_gui_frame::Address,
) -> Option<rho_gui_frame::Project> {
    let root = mailbox.project_of(ThreadId::from_address(address)?)?;
    Some(rho_gui_frame::Project {
        name: mailbox.project_address(root)?,
        address: root.address(),
    })
}

/// Where a shown message stands.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Standing {
    Logged,
    TakenBack,
    /// The user's, not yet in the host's log.
    Sending,
    /// The user's, and the host would not take it.
    Refused(String),
}

/// One message as the thread shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// Stable across refreshes: the message id, or the local copy's time.
    pub key: String,
    /// The message it is, for what another system opens from it; `None`
    /// for a reply still on its way.
    pub id: Option<ThreadId>,
    /// The quiet name line above it, when it has one: a third voice, or
    /// one of several agents' live messages (`rho_chat::voices`).
    pub voice: Option<String>,
    /// Who wrote it: the user, an agent, or rho itself, whose word on the
    /// thread reads like `rho · stopped`.
    pub from: Address,
    /// When the user sent it, for a reply on its way: it reads as sent,
    /// and turns quiet once the host is slow to have it.
    pub at: UnixMs,
    /// The words as written; the content renderer turns them into HTML.
    pub text: String,
    /// Which version of the message it is: an edit moves it on, and the
    /// words are the same while it is.
    pub version: u64,
    /// About how many rows the words wrap to at a message's measure: how
    /// tall it is thought to be until it is drawn.
    pub rows: usize,
    /// The images its words show ([`attached`]).
    pub images: Vec<Attached>,
    pub standing: Standing,
    /// Set on an agent's flash (`chat.Flash`): the now, quiet.
    pub flash: Option<Flash>,
    /// The tangent that starts at it, when messages were written under
    /// it: a thread of its own, which [`Shown::id`] opens.
    pub tangent: Option<Tangent>,
}

/// A tangent under a message, as the line under it says it:
/// `↳ 1 tangent · name · 3 messages · 14:02`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tangent {
    pub name: String,
    /// How many messages were written right under the message.
    pub messages: usize,
    /// When anything in it was last written.
    pub newest: UnixMs,
}

/// What the agents system says an agent of a host is called: its short
/// code (`eng-b8os`) and its label (`name (eng-b8os)`), or `None` when it
/// does not know the agent.
pub type Participants<'a> = &'a dyn Fn(EndpointId, AgentId) -> Option<(String, String)>;

/// A thread's name, its messages in reading order with the user's unsent
/// replies last, and how far it reads: the newest version of a message,
/// which a reply settles through.
pub type Opened = (String, Messages, u64);

/// A thread's messages in reading order, in runs: mail into the thread
/// makes again the runs it lands in, and every other run is the same
/// `Rc`, which a reader of the messages passes over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Messages(Rc<[Rc<[Rc<Shown>]>]>);

impl Messages {
    #[cfg(test)]
    pub(crate) fn new(runs: Vec<Rc<[Rc<Shown>]>>) -> Self {
        Messages(runs.into())
    }

    /// The messages, top to bottom.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Rc<Shown>> + Clone {
        self.0.iter().flat_map(|run| run.iter())
    }

    /// The runs they are kept in.
    pub fn runs(&self) -> &[Rc<[Rc<Shown>]>] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.iter().map(|run| run.len()).sum()
    }

    /// The message `at` places from the top.
    pub fn get(&self, mut at: usize) -> Option<&Rc<Shown>> {
        for run in self.0.iter() {
            match run.get(at) {
                Some(shown) => return Some(shown),
                None => at -= run.len(),
            }
        }
        None
    }

    pub fn last(&self) -> Option<&Rc<Shown>> {
        self.0.iter().rev().find_map(|run| run.last())
    }
}

/// How many kept messages a run of the shown ones is made of.
const RUN: usize = 64;

/// How many of a thread's messages are read at once: a long thread is
/// read newest first, as its view shows the newest first, and the older
/// in later reads ([`ThreadView::reading`]).
const READ_AT_ONCE: usize = 256;

/// One thread as the window shows it, kept as its host's log grows: it
/// keeps the thread's messages in reading order and patches them where a
/// record touched them ([`HostChat::touched_since`]), so mail coming into
/// a long thread reads the messages it touched, not every one, and every
/// other message stays the same `Rc`. Whose voice each message is in,
/// and how its flashes fold ([`Fold`]), are kept with them, and the
/// messages are shown in runs of [`RUN`] kept ones: mail makes again the
/// runs whose messages moved, and every run after a message that came or
/// went.
///
/// Deleted messages are not shown; a flash is the now, not news, so it
/// moves neither how far the thread reads nor whose voice a message is in.
///
/// A thread is read newest first, [`READ_AT_ONCE`] messages a read, as
/// its view shows the newest first: a long one opens at once and reads
/// its older mail in the reads after ([`ThreadView::reading`]).
pub struct ThreadView {
    /// The thread, and how far its host's log was read.
    read: Option<(ThreadId, ChatSeq)>,
    /// Its messages as last read, in reading order: its own message, then
    /// those right under it by id.
    kept: Vec<Kept>,
    /// The user's replies on their way, as last shown.
    local: Rc<[Rc<Shown>]>,
    /// The words of each name line, as last said.
    lines: HashMap<Voiced, String>,
    /// Whose voice each kept message is in, kept with them.
    voices: Voices<Place>,
    /// Each agent's flashes among them, and whose are open.
    flashes: Fold<Place>,
    /// The kept messages as shown, a run for each [`RUN`] of them.
    runs: Vec<Run>,
    /// Where the kept messages begin while older ones are still to read:
    /// those before it in reading order are not kept yet.
    unread: Option<Place>,
    /// How many messages a read reads at once ([`READ_AT_ONCE`]).
    at_once: usize,
}

impl Default for ThreadView {
    fn default() -> Self {
        ThreadView {
            read: None,
            kept: Vec::new(),
            local: Rc::default(),
            lines: HashMap::new(),
            voices: Voices::default(),
            flashes: Fold::default(),
            runs: Vec::new(),
            unread: None,
            at_once: READ_AT_ONCE,
        }
    }
}

/// Where a message reads in its thread: its own message first, then
/// those right under it by id.
type Place = (bool, MessageId);

/// A message of the thread as kept, with what its voice turns on.
struct Kept {
    said: Said,
    /// Its name line as last read; the words are [`ThreadView::lines`].
    voiced: Option<Voiced>,
    shown: Rc<Shown>,
}

/// The messages of a run of kept ones that are shown, and how far they
/// read.
struct Run {
    shown: Rc<[Rc<Shown>]>,
    through: u64,
}

impl Kept {
    /// `mail` as the thread `thread` shows it, before its voice is read:
    /// rho's own word on the thread says it is rho's.
    fn of(chat: &HostChat, thread: ThreadId, mail: &Message) -> Self {
        let voice = match mail.from {
            Address::System { stop, .. } => Some(format!("rho · {}", stop.word())),
            Address::StartFailed => Some("rho · start failed".to_owned()),
            Address::User | Address::Agent(_) => None,
        };
        Kept {
            said: Said::of(mail),
            voiced: None,
            shown: Rc::new(logged(chat, thread, mail, voice)),
        }
    }

    /// The agent whose flash it is.
    fn flash(&self) -> Option<AgentId> {
        self.shown.flash.map(|flash| flash.agent)
    }
}

impl ThreadView {
    /// The thread `id` as `mailbox` holds it now, with the earlier flashes
    /// of the agents `open` shown. `made` is told of each message made
    /// again, as one whose images are to be served.
    pub fn read(
        &mut self,
        mailbox: &Mailbox,
        id: ThreadId,
        participants: Participants,
        open: &HashSet<AgentId>,
        mut made: impl FnMut(&Message),
    ) -> Option<Opened> {
        let chat = mailbox.chat(id.host)?;
        let name = chat.name(id.message)?;
        let place = |message: MessageId| (message != id.message, message);
        let shown = |mail: &&Message| {
            mail.revision != Revision::Deleted
                && (mail.id == id.message || mail.parent == Some(id.message))
        };
        let was = (self.voices.since().copied(), self.voices.several());
        // The messages whose voice may have moved; `None` for every one.
        let mut moved = Some(Vec::new());
        // The messages shown otherwise, and the first that came or went:
        // the runs they are in are made again, and every one after it.
        let mut changed = Vec::new();
        let mut shifted = None::<usize>;
        // The agents whose flashes moved, each with where its newest was.
        let mut flashed = HashMap::<AgentId, Option<Place>>::new();
        match self.read {
            Some((thread, read)) if thread == id && read <= chat.head => {
                let unread = self.unread;
                // What is still to read is read as it is then.
                let touched: Vec<MessageId> = chat
                    .touched_since(read)
                    .filter(|message| unread.is_none_or(|unread| place(*message) >= unread))
                    .collect();
                for message in touched {
                    let at = self
                        .kept
                        .binary_search_by_key(&place(message), |kept| place(kept.said.id));
                    let was_flash = at.ok().and_then(|at| self.kept[at].flash());
                    let now = chat.message(message).filter(shown).map(|mail| {
                        made(mail);
                        Kept::of(chat, id, mail)
                    });
                    for agent in was_flash
                        .into_iter()
                        .chain(now.as_ref().and_then(Kept::flash))
                    {
                        flashed
                            .entry(agent)
                            .or_insert_with(|| self.flashes.newest(agent).copied());
                    }
                    if let Some(agent) = was_flash {
                        self.flashes.put(agent, place(message), false);
                    }
                    if let Some(agent) = now.as_ref().and_then(Kept::flash) {
                        self.flashes.put(agent, place(message), true);
                    }
                    match (at, now) {
                        (Ok(at), Some(mut now)) => {
                            let was = &self.kept[at];
                            // What its voice and fold say is read below,
                            // only where they moved.
                            if !matches!(
                                now.said.from,
                                Address::System { .. } | Address::StartFailed
                            ) {
                                Rc::get_mut(&mut now.shown).expect("just made").voice =
                                    was.shown.voice.clone();
                                now.voiced = was.voiced;
                            }
                            if now.flash() == was.flash() {
                                Rc::get_mut(&mut now.shown).expect("just made").flash =
                                    was.shown.flash;
                            }
                            if now.shown == was.shown {
                                now.shown = was.shown.clone();
                            }
                            self.voices.put(place(message), &was.said, false);
                            self.voices.put(place(message), &now.said, true);
                            moved.as_mut().expect("kept").push(place(message));
                            changed.push(place(message));
                            self.kept[at] = now;
                        }
                        (Ok(at), None) => {
                            let gone = self.kept.remove(at);
                            self.voices.put(place(message), &gone.said, false);
                            shifted = Some(shifted.map_or(at, |was| was.min(at)));
                        }
                        (Err(at), Some(came)) => {
                            self.voices.put(place(message), &came.said, true);
                            moved.as_mut().expect("kept").push(place(message));
                            self.kept.insert(at, came);
                            shifted = Some(shifted.map_or(at, |was| was.min(at)));
                        }
                        (Err(_), None) => {}
                    }
                }
            }
            // Another thread, or a log read from its start again: read
            // afresh, newest first.
            _ => {
                self.kept.clear();
                self.voices = Voices::default();
                self.flashes = Fold::default();
                self.unread = Some((true, MessageId(ChatSeq(u64::MAX))));
                moved = None;
            }
        }
        // The next older messages still to read, at once: read on until
        // one is kept, so each read moves what the thread shows.
        while let Some(unread) = self.unread {
            let under = chat.children(Some(id.message));
            let end = under.partition_point(|message| place(*message) < unread);
            let from = end.saturating_sub(self.at_once);
            let mut older: Vec<MessageId> = under[from..end].to_vec();
            if from == 0 {
                older.insert(0, id.message);
            }
            self.unread = (from > 0).then(|| place(under[from]));
            let came: Vec<Kept> = older
                .into_iter()
                .filter_map(|message| chat.message(message).filter(shown))
                .map(|mail| {
                    made(mail);
                    Kept::of(chat, id, mail)
                })
                .collect();
            for came in &came {
                let at = place(came.said.id);
                self.voices.put(at, &came.said, true);
                if let Some(agent) = came.flash() {
                    flashed
                        .entry(agent)
                        .or_insert_with(|| self.flashes.newest(agent).copied());
                    self.flashes.put(agent, at, true);
                }
                if let Some(moved) = &mut moved {
                    moved.push(at);
                }
            }
            let any = !came.is_empty();
            self.kept.splice(0..0, came);
            shifted = Some(0);
            if any {
                break;
            }
        }
        self.read = Some((id, chat.head));
        // Who holds a live message moved: every one that does, or did.
        if (self.voices.since().copied(), self.voices.several()) != was
            && let Some(moved) = &mut moved
        {
            let from = [was.0, self.voices.since().copied()]
                .into_iter()
                .min()
                .flatten();
            moved.extend(self.voices.live_after(from.as_ref()));
        }
        self.voice(id.host, participants, moved.as_deref(), place, &mut changed);
        // An agent opened or folded shows its earlier flashes or hides
        // them; one whose flashes moved folds them under its newest.
        for agent in self.flashes.open(open) {
            changed.extend(self.flashes.places(agent).copied());
            flashed
                .entry(agent)
                .or_insert_with(|| self.flashes.newest(agent).copied());
        }
        for (agent, newest) in flashed {
            for at in newest
                .into_iter()
                .chain(self.flashes.newest(agent).copied())
            {
                let Ok(at) = self
                    .kept
                    .binary_search_by_key(&at, |kept| place(kept.said.id))
                else {
                    continue;
                };
                let kept = &mut self.kept[at];
                let flash = kept.shown.flash.filter(|flash| flash.agent == agent);
                let earlier = self.flashes.earlier(agent, &place(kept.said.id));
                if let Some(flash) = flash
                    && flash.earlier != earlier
                {
                    Rc::make_mut(&mut kept.shown).flash = Some(Flash { earlier, ..flash });
                }
                changed.push(place(kept.said.id));
            }
        }
        self.show(changed, shifted, place);
        let through = self
            .runs
            .iter()
            .map(|run| run.through)
            .max()
            .unwrap_or_default();
        let local: Vec<Rc<Shown>> = mailbox
            .local_in(id)
            .into_iter()
            .enumerate()
            .map(|(at, outgoing)| {
                let text = content_text(&outgoing.content);
                let now = Shown {
                    key: format!("local-{}", outgoing.at.0),
                    id: None,
                    voice: None,
                    from: Address::User,
                    at: outgoing.at,
                    rows: text_rows(&text),
                    text,
                    // A message on its way keeps its words.
                    version: 0,
                    images: Vec::new(),
                    standing: match &outgoing.state {
                        OutgoingState::Queued => Standing::Sending,
                        OutgoingState::Refused { reason } => Standing::Refused(reason.clone()),
                    },
                    flash: None,
                    tangent: None,
                };
                match self.local.get(at) {
                    Some(was) if **was == now => was.clone(),
                    _ => Rc::new(now),
                }
            })
            .collect();
        if *self.local != *local {
            self.local = local.into();
        }
        let runs = self
            .runs
            .iter()
            .map(|run| run.shown.clone())
            .chain((!self.local.is_empty()).then(|| self.local.clone()))
            .collect();
        Some((name, Messages(runs), through))
    }

    /// Whether older messages of the thread are still to read: the next
    /// read reads more of them.
    pub fn reading(&self) -> bool {
        self.unread.is_some()
    }

    /// Makes again the runs of the kept messages at the places `changed`,
    /// and every run from the kept message `shifted` on.
    fn show(
        &mut self,
        changed: Vec<Place>,
        shifted: Option<usize>,
        place: impl Fn(MessageId) -> Place,
    ) {
        let runs = self.kept.len().div_ceil(RUN);
        let from = shifted.map_or(runs, |at| (at / RUN).min(runs));
        self.runs.truncate(from);
        let made: BTreeSet<usize> = changed
            .iter()
            .filter_map(|at| {
                self.kept
                    .binary_search_by_key(at, |kept| place(kept.said.id))
                    .ok()
            })
            .map(|at| at / RUN)
            .filter(|run| *run < from)
            .collect();
        let run = |at: usize| {
            let kept = &self.kept[at * RUN..self.kept.len().min((at + 1) * RUN)];
            Run {
                shown: kept
                    .iter()
                    .filter(|kept| {
                        kept.flash()
                            .is_none_or(|agent| self.flashes.shows(agent, &place(kept.said.id)))
                    })
                    .map(|kept| kept.shown.clone())
                    .collect(),
                through: kept
                    .iter()
                    .filter(|kept| kept.said.voice != Voice::Flash)
                    .map(|kept| kept.shown.version)
                    .max()
                    .unwrap_or_default(),
            }
        };
        let made: Vec<(usize, Run)> = made.into_iter().map(|at| (at, run(at))).collect();
        let more: Vec<Run> = (self.runs.len()..runs).map(run).collect();
        for (at, now) in made {
            let was = &mut self.runs[at];
            if *was.shown != *now.shown {
                *was = now;
            } else {
                was.through = now.through;
            }
        }
        self.runs.extend(more);
    }

    /// Reads whose voice the kept messages at the places `moved` are in,
    /// every one for `None`, and says it on those whose name line moved,
    /// or on every one whose agent is now called otherwise.
    fn voice(
        &mut self,
        host: EndpointId,
        participants: Participants,
        moved: Option<&[Place]>,
        place: impl Fn(MessageId) -> Place,
        changed: &mut Vec<Place>,
    ) {
        let tag = |agent: AgentId| {
            let code = agent.encoded();
            participants(host, agent)
                .map(|(tag, _)| tag)
                .filter(|tag| *tag != code)
                .unwrap_or_else(|| short_tag(&code))
        };
        let say = |voiced: Voiced| match voiced {
            Voiced::Tagged(agent) => tag(agent),
            Voiced::Named(agent) => {
                let code = agent.encoded();
                participants(host, agent)
                    .map(|(_, label)| label)
                    .filter(|label| *label != code && !label.trim().is_empty())
                    .unwrap_or_else(|| tag(agent))
            }
        };
        let mut renamed = false;
        for (voiced, line) in &mut self.lines {
            let now = say(*voiced);
            if *line != now {
                *line = now;
                renamed = true;
            }
        }
        let several = self.voices.several();
        let mut read = |kept: &mut Kept| {
            if matches!(
                kept.said.from,
                Address::System { .. } | Address::StartFailed
            ) {
                return;
            }
            let voiced = self
                .voices
                .voiced(several, &place(kept.said.id), &kept.said);
            if kept.voiced == voiced && !renamed {
                return;
            }
            kept.voiced = voiced;
            let line = voiced.map(|voiced| {
                self.lines
                    .entry(voiced)
                    .or_insert_with(|| say(voiced))
                    .clone()
            });
            if kept.shown.voice != line {
                Rc::make_mut(&mut kept.shown).voice = line;
                changed.push(place(kept.said.id));
            }
        };
        match moved.filter(|_| !renamed) {
            Some(moved) => {
                for at in moved {
                    if let Ok(at) = self
                        .kept
                        .binary_search_by_key(at, |kept| place(kept.said.id))
                    {
                        read(&mut self.kept[at]);
                    }
                }
            }
            None => self.kept.iter_mut().for_each(read),
        }
    }
}

/// About how many letters a row of a message holds: its measure is 80ch.
const ROW_LETTERS: usize = 80;

/// How many rows `text` wraps to at a message's measure.
pub fn text_rows(text: &str) -> usize {
    text.lines()
        .map(|line| line.chars().count().div_ceil(ROW_LETTERS).max(1))
        .sum::<usize>()
        .max(1)
}

/// The images `mail`, from `host`, attached for its words to show, each
/// with its bytes. Each version of a message has its own URLs, so an
/// edit shows the images it attached.
pub fn attached(host: EndpointId, mail: &Message) -> impl Iterator<Item = (Attached, &[u8])> {
    let (version, _) = mail.version();
    mail.content
        .iter()
        .enumerate()
        .filter_map(move |(index, part)| match part {
            ContentPart::Image {
                data,
                name: Some(name),
                ..
            } => Some((
                Attached::new(
                    name.clone(),
                    &format!("{host}/{}/{}/{index}", mail.id.0.0, version.0),
                ),
                data.as_slice(),
            )),
            _ => None,
        })
}

fn logged(chat: &HostChat, thread: ThreadId, mail: &Message, voice: Option<String>) -> Shown {
    let text = content_text(&mail.content);
    Shown {
        key: format!("m{}", mail.id.0.0),
        id: Some(ThreadId {
            host: thread.host,
            message: mail.id,
        }),
        voice,
        from: mail.from,
        at: mail.at,
        rows: text_rows(&text),
        text,
        version: mail.version().0.0,
        images: attached(thread.host, mail)
            .map(|(image, _)| image)
            .collect(),
        standing: match mail.revision {
            // An edit shows no mark: the words are what the message says now.
            Revision::Original | Revision::Edited { .. } | Revision::Recovered { .. } => {
                Standing::Logged
            }
            Revision::TakenBack { .. } => Standing::TakenBack,
            Revision::Deleted => unreachable!("deleted messages are filtered out"),
        },
        flash: match (mail.from, mail.voice) {
            (Address::Agent(agent), Voice::Flash) => Some(Flash {
                agent,
                earlier: None,
            }),
            _ => None,
        },
        tangent: tangent(chat, thread, mail),
    }
}

/// The tangent that starts at `mail`. The messages under the message a
/// thread opens with are the thread itself, not a tangent.
fn tangent(chat: &HostChat, thread: ThreadId, mail: &Message) -> Option<Tangent> {
    let under = chat.children(Some(mail.id));
    if mail.id == thread.message || under.is_empty() {
        return None;
    }
    Some(Tangent {
        name: chat.name(mail.id).unwrap_or_default(),
        messages: under.len(),
        newest: chat.newest_in(mail.id).map_or(mail.at, |(_, at)| at),
    })
}

#[cfg(test)]
mod tests {
    use rho_agent_hosts::{HostId, Link};
    use rho_agent_types::{
        ChatEvent, ChatRecord, ChatSeq, ContentPart, EndpointId, MessageId, ProjectConfig,
        ProjectId, ProjectMode, ProjectPlace, RuntimeCatalogue, RuntimeLabel,
    };
    use rho_chat::stream::MailEvent;

    use super::*;
    use crate::thread::flashes::Earlier;

    const ENDPOINT: EndpointId = EndpointId([9; 32]);

    fn posted(seq: u64, parent: Option<u64>, voice: Voice, text: &str) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq * 1000),
            event: ChatEvent::Posted {
                parent: parent.map(|parent| MessageId(ChatSeq(parent))),
                retry_of: None,
                thread_reply: None,
                from: Address::User,
                voice,
                content: vec![ContentPart::Text { text: text.into() }],
            },
        }
    }

    fn project(seq: u64, root: u64) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq * 1000),
            event: ChatEvent::Project {
                project: ProjectId(MessageId(ChatSeq(root))),
                config: ProjectConfig {
                    place: ProjectPlace::parse("/tmp/reef").unwrap(),
                    mode: ProjectMode::One,
                    runtime: RuntimeLabel::default(),
                },
            },
        }
    }

    /// A thread shows its flashes, each marked with its agent, but a
    /// flash is no news: how far the thread reads stops at its newest
    /// message. A deleted flash is not shown.
    #[test]
    fn a_thread_shows_its_flashes_without_reading_through_them() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HostId(0), "lab", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(0),
            endpoint: ENDPOINT,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        let agent =
            rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(1)).unwrap();
        let flash = |seq: u64, text: &str| ChatRecord {
            event: ChatEvent::Posted {
                parent: Some(MessageId(ChatSeq(3))),
                retry_of: None,
                thread_reply: None,
                from: Address::Agent(agent),
                voice: Voice::Flash,
                content: vec![ContentPart::Text { text: text.into() }],
            },
            ..posted(seq, None, Voice::Message, "")
        };
        mailbox.heard(MailEvent::Records {
            host: HostId(0),
            records: vec![
                posted(1, None, Voice::Message, "reef"),
                project(2, 1),
                posted(3, Some(1), Voice::Message, "the thread"),
                posted(4, Some(3), Voice::Message, "a reply"),
                flash(5, "Rerunning."),
                flash(6, "Gone."),
                ChatRecord {
                    seq: ChatSeq(7),
                    at: UnixMs(7000),
                    event: ChatEvent::Deleted {
                        message: MessageId(ChatSeq(6)),
                    },
                },
            ],
        });
        let id = ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(3)),
        };
        let (_, shown, through) = ThreadView::default()
            .read(&mailbox, id, &|_, _| None, &HashSet::new(), |_| {})
            .unwrap();
        let texts: Vec<_> = shown
            .iter()
            .map(|shown| (shown.text.as_str(), shown.flash.map(|flash| flash.agent)))
            .collect();
        assert_eq!(
            texts,
            [
                ("the thread", None),
                ("a reply", None),
                ("Rerunning.", Some(agent))
            ]
        );
        assert_eq!(through, 4);
    }

    /// A message with messages written under it starts a tangent, which
    /// the line under it counts by the messages right under it and dates
    /// by the newest anywhere in it; the message the thread opens with
    /// starts none, its messages being the thread.
    #[test]
    fn a_message_with_messages_under_it_starts_a_tangent() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HostId(0), "lab", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(0),
            endpoint: ENDPOINT,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        mailbox.heard(MailEvent::Records {
            host: HostId(0),
            records: vec![
                posted(1, None, Voice::Message, "reef"),
                project(2, 1),
                posted(3, Some(1), Voice::Message, "the thread"),
                posted(4, Some(3), Voice::Message, "a reply"),
                posted(5, Some(3), Voice::Message, "another reply"),
                posted(6, Some(4), Voice::Message, "aside one"),
                posted(7, Some(4), Voice::Message, "aside two"),
                // Deeper in the tangent: it dates the line, but is not
                // right under the message.
                posted(9, Some(6), Voice::Message, "aside deeper"),
            ],
        });
        let id = ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(3)),
        };
        let (_, shown, _) = ThreadView::default()
            .read(&mailbox, id, &|_, _| None, &HashSet::new(), |_| {})
            .unwrap();
        let tangents: Vec<_> = shown
            .iter()
            .map(|shown| (shown.text.as_str(), shown.tangent.clone()))
            .collect();
        assert_eq!(
            tangents,
            [
                ("the thread", None),
                (
                    "a reply",
                    Some(Tangent {
                        name: "a reply".to_owned(),
                        messages: 2,
                        newest: UnixMs(9000),
                    })
                ),
                ("another reply", None),
            ]
        );
    }

    /// A thread view kept as the log grows shows what a fresh one shows
    /// after every record, and a message no record touched since is the
    /// same `Rc` as before.
    #[test]
    fn a_kept_thread_view_is_a_fresh_one_after_each_record() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HostId(0), "lab", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(0),
            endpoint: ENDPOINT,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        let agent =
            rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(1)).unwrap();
        let other =
            rho_agent_types::AgentId::from_counter(2, &rho_agent_types::AgentIdDomain(1)).unwrap();
        let from = |seq: u64, parent: u64, agent, voice, text: &str| ChatRecord {
            event: ChatEvent::Posted {
                parent: Some(MessageId(ChatSeq(parent))),
                retry_of: None,
                thread_reply: None,
                from: Address::Agent(agent),
                voice,
                content: vec![ContentPart::Text { text: text.into() }],
            },
            ..posted(seq, None, Voice::Message, "")
        };
        let at = |seq: u64, event| ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq * 1000),
            event,
        };
        let message = |seq: u64| MessageId(ChatSeq(seq));
        let records = vec![
            posted(1, None, Voice::Message, "reef"),
            project(2, 1),
            posted(3, Some(1), Voice::Message, "the thread"),
            posted(4, Some(3), Voice::Message, "a reply"),
            from(5, 3, agent, Voice::Message, "an agent's words"),
            // The second agent in the thread: the first one's voice
            // changes with nothing it wrote touched.
            from(6, 3, other, Voice::Message, "another agent"),
            posted(7, Some(4), Voice::Message, "an aside"),
            from(8, 3, agent, Voice::Flash, "Rerunning."),
            at(
                9,
                ChatEvent::Edited {
                    message: message(4),
                    content: vec![ContentPart::Text {
                        text: "a reply, edited".into(),
                    }],
                },
            ),
            at(
                10,
                ChatEvent::Named {
                    thread: message(4),
                    name: "the aside".into(),
                },
            ),
            posted(11, Some(7), Voice::Message, "deeper"),
            posted(12, Some(1), Voice::Message, "elsewhere"),
            posted(13, Some(12), Voice::Message, "comes in"),
            // In from elsewhere, with what hangs under it.
            at(
                14,
                ChatEvent::Reparented {
                    message: message(12),
                    parent: Some(message(5)),
                },
            ),
            // Out to elsewhere: its aside goes with it.
            at(
                15,
                ChatEvent::Reparented {
                    message: message(4),
                    parent: Some(message(1)),
                },
            ),
            at(
                16,
                ChatEvent::Deleted {
                    message: message(6),
                },
            ),
            at(
                17,
                ChatEvent::Deleted {
                    message: message(8),
                },
            ),
            posted(18, Some(3), Voice::Message, "the newest"),
            // Two agents answer it, each live and tagged; the user's next
            // word answers both, and their tags go.
            from(19, 3, agent, Voice::Message, "one answer"),
            from(20, 3, other, Voice::Message, "another answer"),
            posted(21, Some(3), Voice::Message, "thanks, both"),
        ];
        let id = ThreadId {
            host: ENDPOINT,
            message: message(3),
        };
        let mut kept = ThreadView::default();
        let mut was = Messages::default();
        let mut same = 0;
        for record in records {
            let seq = record.seq;
            mailbox.heard(MailEvent::Records {
                host: HostId(0),
                records: vec![record],
            });
            let Some(fresh) =
                ThreadView::default().read(&mailbox, id, &|_, _| None, &HashSet::new(), |_| {})
            else {
                continue;
            };
            let mut made = Vec::new();
            let opened = kept
                .read(&mailbox, id, &|_, _| None, &HashSet::new(), |mail| {
                    made.push(mail.id)
                })
                .unwrap();
            assert_eq!(opened, fresh, "after {seq:?}");
            let touched: std::collections::HashSet<MessageId> = mailbox
                .chat(ENDPOINT)
                .unwrap()
                .touched_since(ChatSeq(seq.0 - 1))
                .collect();
            for shown in opened.1.iter() {
                let message = shown.id.unwrap().message;
                // Made again only when touched or new.
                if made.contains(&message) {
                    assert!(
                        touched.contains(&message) || !was.iter().any(|was| was.id == shown.id),
                        "{message:?} made again after {seq:?}"
                    );
                }
                let before = was.iter().find(|was| was.id == shown.id);
                if let Some(before) = before.filter(|_| !touched.contains(&message)) {
                    if before == shown {
                        assert!(Rc::ptr_eq(before, shown), "{message:?} after {seq:?}");
                        same += 1;
                    }
                }
            }
            was = opened.1;
        }
        assert!(same > 20, "kept {same}");
        // An agent the agents system comes to name is called so on the
        // messages kept, as on a fresh read.
        mailbox.heard(MailEvent::Records {
            host: HostId(0),
            records: vec![
                from(22, 3, agent, Voice::Message, "live again"),
                from(23, 3, other, Voice::Message, "and another"),
            ],
        });
        let named =
            |_, who: AgentId| (who == agent).then(|| ("eng-pip".to_owned(), "pip".to_owned()));
        kept.read(&mailbox, id, &|_, _| None, &HashSet::new(), |_| {})
            .unwrap();
        let opened = kept
            .read(&mailbox, id, &named, &HashSet::new(), |_| {})
            .unwrap();
        let fresh = ThreadView::default()
            .read(&mailbox, id, &named, &HashSet::new(), |_| {})
            .unwrap();
        assert_eq!(opened, fresh);
        assert!(
            opened
                .1
                .iter()
                .any(|shown| shown.voice.as_deref() == Some("eng-pip"))
        );
    }

    /// A long thread kept as its flashes come and go, and as the user
    /// opens and folds an agent's earlier flashes, shows what a fresh one
    /// shows; mail into it makes again only the runs it moves, and every
    /// one after a message that came or went.
    #[test]
    fn a_kept_thread_view_folds_flashes_as_a_fresh_one_in_runs() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HostId(0), "lab", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(0),
            endpoint: ENDPOINT,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        let domain = rho_agent_types::AgentIdDomain(1);
        let a = AgentId::from_counter(1, &domain).unwrap();
        let b = AgentId::from_counter(2, &domain).unwrap();
        let from = |seq: u64, agent, voice| ChatRecord {
            event: ChatEvent::Posted {
                parent: Some(MessageId(ChatSeq(3))),
                retry_of: None,
                thread_reply: None,
                from: Address::Agent(agent),
                voice,
                content: vec![ContentPart::Text {
                    text: format!("said at {seq}"),
                }],
            },
            ..posted(seq, None, Voice::Message, "")
        };
        let at = |seq: u64, event| ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq * 1000),
            event,
        };
        let message = |seq: u64| MessageId(ChatSeq(seq));
        // The thread's own message, then 150 under it: three runs, with
        // both agents' flashes in each.
        let mut records = vec![
            posted(1, None, Voice::Message, "reef"),
            project(2, 1),
            posted(3, Some(1), Voice::Message, "the thread"),
        ];
        records.extend((4..154).map(|seq| match seq {
            seq if seq % 5 == 0 => from(seq, a, Voice::Flash),
            seq if seq % 7 == 0 => from(seq, b, Voice::Flash),
            seq if seq % 2 == 0 => from(seq, a, Voice::Message),
            seq => posted(seq, Some(3), Voice::Message, "the user's"),
        }));
        mailbox.heard(MailEvent::Records {
            host: HostId(0),
            records,
        });
        let id = ThreadId {
            host: ENDPOINT,
            message: message(3),
        };
        let none = HashSet::new();
        let fresh = |mailbox: &Mailbox, open: &HashSet<AgentId>| {
            ThreadView::default()
                .read(mailbox, id, &|_, _| None, open, |_| {})
                .unwrap()
        };
        let mut kept = ThreadView::default();
        let mut was = kept
            .read(&mailbox, id, &|_, _| None, &none, |_| {})
            .unwrap();
        assert_eq!(was, fresh(&mailbox, &none));
        assert_eq!(was.1.runs().len(), 3);
        // Each step, with the runs it leaves the same `Rc`.
        let steps = [
            // a's newest moves on within the last run.
            (from(154, a, Voice::Flash), vec![0, 1]),
            // and back, as it is deleted.
            (
                at(
                    155,
                    ChatEvent::Deleted {
                        message: message(154),
                    },
                ),
                vec![0, 1],
            ),
            // An edit in the middle run; one to a flash folded there
            // shows nothing new.
            (
                at(
                    156,
                    ChatEvent::Edited {
                        message: message(101),
                        content: vec![ContentPart::Text {
                            text: "edited".into(),
                        }],
                    },
                ),
                vec![0, 2],
            ),
            (
                at(
                    157,
                    ChatEvent::Edited {
                        message: message(100),
                        content: vec![ContentPart::Text {
                            text: "edited".into(),
                        }],
                    },
                ),
                vec![0, 1, 2],
            ),
            // b's two flashes in the last run are deleted: its newest is
            // now one in the middle run, which folds them again.
            (
                at(
                    158,
                    ChatEvent::Deleted {
                        message: message(133),
                    },
                ),
                vec![0, 1],
            ),
            (
                at(
                    159,
                    ChatEvent::Deleted {
                        message: message(147),
                    },
                ),
                vec![0],
            ),
            // A message near the top goes: every run moves.
            (
                at(
                    160,
                    ChatEvent::Deleted {
                        message: message(10),
                    },
                ),
                vec![],
            ),
            // b's newest moves from the middle run to the end.
            (from(161, b, Voice::Flash), vec![0]),
        ];
        for (record, same) in steps {
            let seq = record.seq;
            mailbox.heard(MailEvent::Records {
                host: HostId(0),
                records: vec![record],
            });
            let opened = kept
                .read(&mailbox, id, &|_, _| None, &none, |_| {})
                .unwrap();
            assert_eq!(opened, fresh(&mailbox, &none), "after {seq:?}");
            let kept_runs: Vec<usize> = (0..opened.1.runs().len().min(was.1.runs().len()))
                .filter(|at| Rc::ptr_eq(&opened.1.runs()[*at], &was.1.runs()[*at]))
                .collect();
            assert_eq!(kept_runs, same, "after {seq:?}");
            was = opened;
        }
        // Each agent's earlier flashes open and fold, the other's staying
        // folded.
        let flashes = |opened: &Opened, agent| -> Vec<(u64, Option<Earlier>)> {
            opened
                .1
                .iter()
                .filter_map(|shown| {
                    let flash = shown.flash.filter(|flash| flash.agent == agent)?;
                    Some((shown.id?.message.0.0, flash.earlier))
                })
                .collect()
        };
        assert_eq!(
            flashes(&was, b),
            [(
                161,
                Some(Earlier {
                    count: 15,
                    open: false
                })
            )]
        );
        for open in [
            HashSet::from([a]),
            HashSet::from([a, b]),
            HashSet::from([b]),
            none,
        ] {
            let opened = kept
                .read(&mailbox, id, &|_, _| None, &open, |_| {})
                .unwrap();
            assert_eq!(opened, fresh(&mailbox, &open), "{open:?}");
            let shown_a = flashes(&opened, a);
            match open.contains(&a) {
                true => assert_eq!(shown_a.len(), 29),
                false => assert_eq!(shown_a.len(), 1),
            }
            assert_eq!(
                shown_a.last(),
                Some(&(
                    150,
                    Some(Earlier {
                        count: 28,
                        open: open.contains(&a)
                    })
                ))
            );
        }
    }

    /// A long thread opens with its newest messages and reads the older
    /// ones in the reads after, newest first; read to its start, with mail
    /// coming in on the way to messages read and not yet read, it shows
    /// what a thread read whole shows, voices and folded flashes too.
    #[test]
    fn a_long_thread_reads_newest_first_and_ends_as_one_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HostId(0), "lab", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(0),
            endpoint: ENDPOINT,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        let domain = rho_agent_types::AgentIdDomain(1);
        let a = AgentId::from_counter(1, &domain).unwrap();
        let b = AgentId::from_counter(2, &domain).unwrap();
        let from = |seq: u64, agent, voice| ChatRecord {
            event: ChatEvent::Posted {
                parent: Some(MessageId(ChatSeq(3))),
                retry_of: None,
                thread_reply: None,
                from: Address::Agent(agent),
                voice,
                content: vec![ContentPart::Text {
                    text: format!("said at {seq}"),
                }],
            },
            ..posted(seq, None, Voice::Message, "")
        };
        let mut records = vec![
            posted(1, None, Voice::Message, "reef"),
            project(2, 1),
            posted(3, Some(1), Voice::Message, "the thread"),
        ];
        // The user's last word is early, so who holds a live message is
        // known only once the oldest are read.
        records.extend((4..120).map(|seq| match seq {
            seq if seq % 5 == 0 => from(seq, a, Voice::Flash),
            seq if seq % 7 == 0 => from(seq, b, Voice::Flash),
            seq if seq == 9 => posted(seq, Some(3), Voice::Message, "the user's"),
            seq if seq % 11 == 0 => from(seq, a, Voice::ToAgent(b)),
            seq if seq % 3 == 0 => from(seq, b, Voice::Message),
            seq => from(seq, a, Voice::Message),
        }));
        mailbox.heard(MailEvent::Records {
            host: HostId(0),
            records,
        });
        let id = ThreadId {
            host: ENDPOINT,
            message: MessageId(ChatSeq(3)),
        };
        let none = HashSet::new();
        let whole = |mailbox: &Mailbox| {
            let mut view = ThreadView {
                at_once: usize::MAX,
                ..ThreadView::default()
            };
            let opened = view.read(mailbox, id, &|_, _| None, &none, |_| {}).unwrap();
            assert!(!view.reading());
            opened
        };
        let ids = |opened: &Opened| -> Vec<u64> {
            opened
                .1
                .iter()
                .map(|shown| shown.id.unwrap().message.0.0)
                .collect()
        };
        let mut view = ThreadView {
            at_once: 16,
            ..ThreadView::default()
        };
        let first = view
            .read(&mailbox, id, &|_, _| None, &none, |_| {})
            .unwrap();
        assert!(view.reading());
        let all = ids(&whole(&mailbox));
        let newest = ids(&first);
        assert!(
            !newest.is_empty() && newest.len() < all.len() && all.ends_with(&newest),
            "the newest first: {newest:?}"
        );
        let mut reads = 1;
        let mut seq = 120;
        while view.reading() {
            // Mail comes to a message not read yet, to one read, and as a
            // new flash.
            let edited = |message: u64, seq: u64| ChatRecord {
                seq: ChatSeq(seq),
                at: UnixMs(seq * 1000),
                event: ChatEvent::Edited {
                    message: MessageId(ChatSeq(message)),
                    content: vec![ContentPart::Text {
                        text: format!("edited at {seq}"),
                    }],
                },
            };
            mailbox.heard(MailEvent::Records {
                host: HostId(0),
                records: vec![
                    edited(4 + reads, seq),
                    edited(118 - reads, seq + 1),
                    from(seq + 2, b, Voice::Flash),
                ],
            });
            seq += 3;
            view.read(&mailbox, id, &|_, _| None, &none, |_| {})
                .unwrap();
            reads += 1;
        }
        assert!(reads > 5, "read in {reads}");
        let opened = view
            .read(&mailbox, id, &|_, _| None, &none, |_| {})
            .unwrap();
        assert_eq!(opened, whole(&mailbox));
    }

    /// Threads are listed by their newest words, not by when they began;
    /// a root that is no project and a deleted thread are not listed.
    #[test]
    fn threads_are_newest_first_by_their_latest_words() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HostId(0), "lab", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(0),
            endpoint: ENDPOINT,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        let agent =
            rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(1)).unwrap();
        mailbox.heard(MailEvent::Records {
            host: HostId(0),
            records: vec![
                posted(1, None, Voice::Message, "reef"),
                project(2, 1),
                posted(3, Some(1), Voice::Message, "older thread"),
                posted(4, Some(1), Voice::Message, "newer thread"),
                posted(5, None, Voice::Message, "a root for one agent"),
                posted(6, Some(5), Voice::Message, "not the user's"),
                posted(7, Some(1), Voice::ToAgent(agent), "between agents"),
                posted(8, Some(1), Voice::Message, "deleted thread"),
                ChatRecord {
                    seq: ChatSeq(9),
                    at: UnixMs(9000),
                    event: ChatEvent::Deleted {
                        message: MessageId(ChatSeq(8)),
                    },
                },
                // A reply makes the older thread the newest.
                posted(10, Some(3), Voice::Message, "a reply"),
            ],
        });
        let rows = threads(&mailbox);
        let names: Vec<_> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["older thread", "newer thread"]);
        assert_eq!(rows[0].latest, UnixMs(10_000));
        assert_eq!(rows[0].project, "reef");
        // A thread, a reply deep in it and the project's own thread are in
        // the project at the root; a root that is no project is in none.
        let at = |seq: u64| {
            ThreadId {
                host: ENDPOINT,
                message: MessageId(ChatSeq(seq)),
            }
            .address()
        };
        let reef = Some(rho_gui_frame::Project {
            address: at(1),
            name: "reef".to_owned(),
        });
        for seq in [1, 3, 10] {
            assert_eq!(super::project(&mailbox, &at(seq)), reef, "{seq}");
        }
        for seq in [5, 6, 99] {
            assert_eq!(super::project(&mailbox, &at(seq)), None, "{seq}");
        }
        let (name, shown, _) = ThreadView::default()
            .read(&mailbox, rows[0].id, &|_, _| None, &HashSet::new(), |_| {})
            .unwrap();
        assert_eq!(name, "older thread");
        let texts: Vec<_> = shown.iter().map(|shown| shown.text.as_str()).collect();
        assert_eq!(
            texts,
            ["older thread", "a reply"],
            "opening first, then replies"
        );
    }
}
