//! What the window shows of the mail, read from the [`Mailbox`]: the
//! threads to pick from, and one thread's messages top to bottom.

use rho_agent_types::{Address, Message, Revision, ThreadWork, UnixMs, Voice, content_text};
use rho_chat::ThreadId;
use rho_chat::mailbox::Mailbox;
use rho_chat::names::ProjectNames;
use rho_chat::outbox::OutgoingState;

/// One thread in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadRow {
    pub id: ThreadId,
    pub name: String,
    /// Its project's address: the project's name, with the host's when
    /// another host has a project of that name.
    pub project: String,
    /// When anything in it was last written.
    pub latest: UnixMs,
    pub work: Option<ThreadWork>,
}

/// Every thread the user reads, newest first: the messages right under
/// each project, as `Places` lists them in rho-gui. One agent's words to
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
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    /// Stable across refreshes: the message id, or the local copy's time.
    pub key: String,
    pub author: String,
    pub mine: bool,
    pub at: UnixMs,
    /// The words as written; the content renderer turns them into HTML.
    pub text: String,
    pub standing: Standing,
}

/// A thread's head and its messages in reading order, the user's unsent
/// replies last. Deleted messages and flashes are not shown.
pub fn thread(mailbox: &Mailbox, id: ThreadId) -> Option<(String, Vec<Shown>)> {
    let chat = mailbox.chat(id.host)?;
    let name = chat.name(id.message)?;
    let mut shown: Vec<Shown> = chat
        .reading_order(id.message)
        .filter(|mail| mail.voice != Voice::Flash && mail.revision != Revision::Deleted)
        .map(logged)
        .collect();
    shown.extend(mailbox.local_in(id).into_iter().map(|outgoing| Shown {
        key: format!("local-{}", outgoing.at.0),
        author: "you".to_owned(),
        mine: true,
        at: outgoing.at,
        text: content_text(&outgoing.content),
        standing: match &outgoing.state {
            OutgoingState::Queued => Standing::Sending,
            OutgoingState::Refused { reason } => Standing::Refused(reason.clone()),
        },
    }));
    Some((name, shown))
}

fn logged(mail: &Message) -> Shown {
    let author = match mail.from {
        Address::User => "you".to_owned(),
        Address::Agent(agent) => agent.encoded(),
        Address::System { stop, .. } => format!("rho · {}", stop.word()),
        Address::StartFailed => "rho · start failed".to_owned(),
    };
    Shown {
        key: format!("m{}", mail.id.0.0),
        author,
        mine: mail.from == Address::User,
        at: mail.at,
        text: content_text(&mail.content),
        standing: match mail.revision {
            Revision::Original => Standing::Logged,
            Revision::Edited { .. } | Revision::Recovered { .. } => Standing::Edited,
            Revision::TakenBack { .. } => Standing::TakenBack,
            Revision::Deleted => unreachable!("deleted messages are filtered out"),
        },
    }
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

    /// Threads are listed by their newest words, not by when they began;
    /// a root that is no project and a deleted thread are not listed.
    #[test]
    fn threads_are_newest_first_by_their_latest_words() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HostId(0), "lab", &Link::detached());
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
        let (name, shown) = thread(&mailbox, rows[0].id).unwrap();
        assert_eq!(name, "older thread");
        let texts: Vec<_> = shown.iter().map(|shown| shown.text.as_str()).collect();
        assert_eq!(
            texts,
            ["older thread", "a reply"],
            "opening first, then replies"
        );
    }
}
