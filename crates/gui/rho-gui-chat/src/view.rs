//! What the window shows of the mail, read from the [`Mailbox`]: the
//! threads to pick from, and one thread's messages top to bottom.

use std::collections::HashMap;
use std::rc::Rc;

use rho_agent_types::{
    Address, AgentId, ChatSeq, ContentPart, EndpointId, Message, MessageId, Revision, ThreadWork,
    UnixMs, Voice, content_text,
};
use rho_chat::mailbox::Mailbox;
use rho_chat::names::ProjectNames;
use rho_chat::outbox::OutgoingState;
use rho_chat::voices::{Said, Voiced, short_tag, voices};
use rho_chat::{HostChat, ThreadId};
use rho_dealer::Addressed as _;
use rho_gui_content::Attached;

use crate::thread::flashes::Flash;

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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    Logged,
    Edited,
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
pub type Opened = (String, Vec<Rc<Shown>>, u64);

/// One thread as the window shows it, kept as its host's log grows: it
/// keeps the thread's messages in reading order and patches them where a
/// record touched them ([`HostChat::touched_since`]), so mail coming into
/// a long thread reads the messages it touched, not every one, and every
/// other message stays the same `Rc`. Whose voice each message is in is
/// read again over the kept order, which costs no lookup of the log.
///
/// Deleted messages are not shown; flashes are, every one
/// ([`fold`](crate::thread::flashes::fold) folds them), but a flash is
/// the now, not news, so it moves neither how far the thread reads nor
/// whose voice a message is in.
#[derive(Default)]
pub struct ThreadView {
    /// The thread, and how far its host's log was read.
    read: Option<(ThreadId, ChatSeq)>,
    /// Its messages as last read, in reading order: its own message, then
    /// those right under it by id.
    kept: Vec<Kept>,
    /// The user's replies on their way, as last shown.
    local: Vec<Rc<Shown>>,
    /// The words of each name line, as last said.
    lines: HashMap<Voiced, String>,
}

/// A message of the thread as kept, with what its voice turns on.
struct Kept {
    said: Said,
    /// The version it reads as: how far the thread reads ([`Opened`]).
    version: u64,
    /// Its name line as last read; the words are [`ThreadView::lines`].
    voiced: Option<Voiced>,
    shown: Rc<Shown>,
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
            version: mail.version().0.0,
            voiced: None,
            shown: Rc::new(logged(chat, thread, mail, voice)),
        }
    }
}

impl ThreadView {
    /// The thread `id` as `mailbox` holds it now. `made` is told of each
    /// message made again, as one whose images are to be served.
    pub fn read(
        &mut self,
        mailbox: &Mailbox,
        id: ThreadId,
        participants: Participants,
        mut made: impl FnMut(&Message),
    ) -> Option<Opened> {
        let chat = mailbox.chat(id.host)?;
        let name = chat.name(id.message)?;
        // Its own message first, then those under it by id.
        let place = |message: MessageId| (message != id.message, message);
        let shown = |mail: &&Message| {
            mail.revision != Revision::Deleted
                && (mail.id == id.message || mail.parent == Some(id.message))
        };
        match self.read {
            Some((thread, read)) if thread == id && read <= chat.head => {
                let touched: Vec<MessageId> = chat.touched_since(read).collect();
                for message in touched {
                    let at = self
                        .kept
                        .binary_search_by_key(&place(message), |kept| place(kept.said.id));
                    match (at, chat.message(message).filter(shown)) {
                        (Ok(at), Some(mail)) => {
                            made(mail);
                            let was = &self.kept[at];
                            let mut now = Kept::of(chat, id, mail);
                            if !matches!(mail.from, Address::System { .. } | Address::StartFailed) {
                                Rc::get_mut(&mut now.shown).expect("just made").voice =
                                    was.shown.voice.clone();
                                now.voiced = was.voiced;
                            }
                            if now.shown == was.shown {
                                now.shown = was.shown.clone();
                            }
                            self.kept[at] = now;
                        }
                        (Ok(at), None) => {
                            self.kept.remove(at);
                        }
                        (Err(at), Some(mail)) => {
                            made(mail);
                            self.kept.insert(at, Kept::of(chat, id, mail));
                        }
                        (Err(_), None) => {}
                    }
                }
            }
            // Another thread, or a log read from its start again: read
            // whole.
            _ => {
                self.kept = chat
                    .reading_order(id.message)
                    .filter(|mail| mail.revision != Revision::Deleted)
                    .map(|mail| {
                        made(mail);
                        Kept::of(chat, id, mail)
                    })
                    .collect();
            }
        }
        self.read = Some((id, chat.head));
        self.voice(id.host, participants);
        let through = self
            .kept
            .iter()
            .filter(|kept| kept.said.voice != Voice::Flash)
            .map(|kept| kept.version)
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
        self.local = local;
        let shown = self
            .kept
            .iter()
            .map(|kept| kept.shown.clone())
            .chain(self.local.iter().cloned())
            .collect();
        Some((name, shown, through))
    }

    /// Reads whose voice each kept message is in, and says it on those
    /// whose name line moved, or whose agent is now called otherwise.
    fn voice(&mut self, host: EndpointId, participants: Participants) {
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
        let order: Vec<Said> = self.kept.iter().map(|kept| kept.said).collect();
        for (kept, voiced) in self.kept.iter_mut().zip(voices(&order)) {
            if matches!(
                kept.said.from,
                Address::System { .. } | Address::StartFailed
            ) || (kept.voiced == voiced && !renamed)
            {
                continue;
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
            }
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
            Revision::Original => Standing::Logged,
            Revision::Edited { .. } | Revision::Recovered { .. } => Standing::Edited,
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
            .read(&mailbox, id, &|_, _| None, |_| {})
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
            .read(&mailbox, id, &|_, _| None, |_| {})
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
        ];
        let id = ThreadId {
            host: ENDPOINT,
            message: message(3),
        };
        let mut kept = ThreadView::default();
        let mut was: Vec<Rc<Shown>> = Vec::new();
        let mut same = 0;
        for record in records {
            let seq = record.seq;
            mailbox.heard(MailEvent::Records {
                host: HostId(0),
                records: vec![record],
            });
            let Some(fresh) = ThreadView::default().read(&mailbox, id, &|_, _| None, |_| {}) else {
                continue;
            };
            let mut made = Vec::new();
            let opened = kept
                .read(&mailbox, id, &|_, _| None, |mail| made.push(mail.id))
                .unwrap();
            assert_eq!(opened, fresh, "after {seq:?}");
            let touched: std::collections::HashSet<MessageId> = mailbox
                .chat(ENDPOINT)
                .unwrap()
                .touched_since(ChatSeq(seq.0 - 1))
                .collect();
            for shown in &opened.1 {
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
                from(19, 3, agent, Voice::Message, "live again"),
                from(20, 3, other, Voice::Message, "and another"),
            ],
        });
        let named =
            |_, who: AgentId| (who == agent).then(|| ("eng-pip".to_owned(), "pip".to_owned()));
        kept.read(&mailbox, id, &|_, _| None, |_| {}).unwrap();
        let opened = kept.read(&mailbox, id, &named, |_| {}).unwrap();
        let fresh = ThreadView::default()
            .read(&mailbox, id, &named, |_| {})
            .unwrap();
        assert_eq!(opened, fresh);
        assert!(
            opened
                .1
                .iter()
                .any(|shown| shown.voice.as_deref() == Some("eng-pip"))
        );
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
            .read(&mailbox, rows[0].id, &|_, _| None, |_| {})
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
