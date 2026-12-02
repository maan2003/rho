//! How words a thread's Draft holds go out (`chat.flow Start a thread`):
//! what the hosts offer the tokens in them ([`catalog`]), what a send
//! does with them ([`plan`]), and the commands that open a thread to
//! write: `new thread` (`space n`, `alt-n`, `i` on the Desk), `new local
//! thread`, and `fork thread`.
//!
//! A `🔒` local thread has no catalog: its tokens never complete, route
//! or start anything, and nothing here sends its words.

use std::ops::Range;

use rho_agent_types::{Directives, EndpointId, LabelBinding, LabelName, MessageId};
use rho_chat::draft::{Draft, Unsent, UnsentState};
use rho_chat::mailbox::Mailbox;
use rho_chat::{LocalThreadId, ThreadId};
use rho_dealer::Addressed as _;
use rho_gui_frame::{Frame, NEW_THREAD, Spelling};
use rho_local::EntryId;
use rho_tokens::{Catalog, Host, Why};

use crate::key::ThreadKey;

pub static NEW_LOCAL_THREAD: Spelling = Spelling {
    name: "new local thread",
    aliases: &[
        ("new note", 9),
        ("note", 8),
        ("local thread", 8),
        ("jot", 6),
        ("remember", 4),
    ],
    argument: None,
};

/// One attached host as the tokens read it: its labels and runtimes.
fn host(mailbox: &Mailbox, endpoint: EndpointId) -> Option<Host<EndpointId>> {
    let chat = mailbox.chat(endpoint)?;
    Some(Host {
        id: endpoint,
        alias: mailbox.host_name(endpoint),
        labels: chat
            .labels()
            .map(|(name, binding)| (name.clone(), binding.clone()))
            .collect(),
        runtimes: mailbox
            .runtime_catalogue(endpoint)
            .map_or_else(Vec::new, |catalogue| {
                catalogue
                    .choices
                    .iter()
                    .map(|choice| choice.label.clone())
                    .collect()
            }),
    })
}

/// Every attached host, in the order it was attached.
fn attached(mailbox: &Mailbox) -> Vec<Host<EndpointId>> {
    let mut hosts: Vec<_> = mailbox
        .hosts()
        .into_iter()
        .filter_map(|(endpoint, _)| Some((mailbox.host_of(endpoint)?, endpoint)))
        .collect();
    hosts.sort();
    hosts
        .into_iter()
        .filter_map(|(_, endpoint)| host(mailbox, endpoint))
        .collect()
}

/// Where the words being sent are written: the thread's Draft, or in
/// place, over a reply its host refused or over the thread's opening
/// words, sent and queued or refused, or a start that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Where {
    Draft,
    Refused,
    Opening,
}

/// What the tokens in words `sending` sends are read against: every
/// attached host for a fresh thread or a start written again, which
/// reads as a start does so words that would choose another host are
/// seen to (and refused, [`plan`]); the thread's own for a reply or a
/// tangent. The value directives act in a fresh thread and in a retry.
/// A fresh thread's `:` offers first the workspace of the thread it was
/// opened from ([`opened_from`]). A reply only tags: of its host's labels it knows the plain tags alone,
/// so a workspace or swarm label in it is a word and never a second
/// workspace or swarm on the thread. A `🔒` thread has none.
pub(crate) fn catalog(mailbox: &Mailbox, key: ThreadKey, at: Where) -> Option<Catalog<EndpointId>> {
    let sending = Sending::of(mailbox, key, at)?;
    Some(match (key, sending) {
        (ThreadKey::Remote(thread), Sending::Retry(_)) => Catalog {
            hosts: attached(mailbox),
            opened_from: Some(thread.host),
            origin_workspace: None,
            directives: true,
        },
        (ThreadKey::Remote(thread), _) => {
            let mut hosts: Vec<_> = host(mailbox, thread.host).into_iter().collect();
            for host in &mut hosts {
                host.labels
                    .retain(|(_, binding)| *binding == LabelBinding::Tag);
            }
            Catalog {
                hosts,
                opened_from: Some(thread.host),
                origin_workspace: None,
                directives: false,
            }
        }
        (ThreadKey::Unsent(id), _) => {
            let unsent = mailbox.unsent(id)?;
            match unsent.under {
                Some(under) => Catalog {
                    hosts: host(mailbox, under.host).into_iter().collect(),
                    opened_from: Some(under.host),
                    origin_workspace: None,
                    directives: false,
                },
                None => Catalog {
                    hosts: attached(mailbox),
                    opened_from: unsent.origin.map(|origin| origin.host),
                    origin_workspace: unsent
                        .origin
                        .and_then(|origin| workspace_of(mailbox, origin)),
                    directives: true,
                },
            }
        }
        (ThreadKey::Local(_), _) => return None,
    })
}

/// What sending words is, by their thread and where they are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sending {
    /// A fresh thread's opening.
    Start,
    /// A forked tangent's first words, under its message.
    Tangent,
    /// A reply in a host's thread.
    Reply,
    /// The opening words of a start its host could not begin, `failed`,
    /// written again: it starts again. So does a reply written again
    /// that its host refused while the start waits.
    Retry(MessageId),
}

impl Sending {
    pub(crate) fn of(mailbox: &Mailbox, key: ThreadKey, at: Where) -> Option<Self> {
        match key {
            ThreadKey::Local(_) => None,
            ThreadKey::Remote(thread) => match (at, mailbox.failed_start(thread)) {
                (Where::Draft, _) | (Where::Refused, None) => Some(Self::Reply),
                (Where::Refused | Where::Opening, Some(failed)) => Some(Self::Retry(failed)),
                (Where::Opening, None) => None,
            },
            ThreadKey::Unsent(id) => match at {
                Where::Draft | Where::Opening => Some(match mailbox.unsent(id)?.under {
                    Some(_) => Self::Tangent,
                    None => Self::Start,
                }),
                Where::Refused => None,
            },
        }
    }
}

/// What a send does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Nothing goes: what the echo line says.
    Refuse(String),
    /// Nothing goes this once: tokens nothing knows, which sent again are
    /// words.
    Unknown(String),
    Start {
        host: EndpointId,
        labels: Vec<LabelName>,
        directives: Directives,
    },
    Tangent {
        labels: Vec<LabelName>,
    },
    Reply {
        labels: Vec<LabelName>,
    },
    Retry {
        failed: MessageId,
        labels: Vec<LabelName>,
        directives: Directives,
    },
}

/// What sending `draft`, written in `key` `at` its Draft or in place,
/// does (`held`: the user was told of its unknown tokens on this very
/// text). Once its words are sent, its Draft is what follows them and
/// waits to be its thread's; a host's thread whose start failed takes no
/// reply until its opening words, written again, start it.
pub(crate) fn plan_of(
    mailbox: &Mailbox,
    key: ThreadKey,
    at: Where,
    draft: &Draft,
    held: bool,
) -> Option<Plan> {
    let sending = Sending::of(mailbox, key, at)?;
    let catalog = catalog(mailbox, key, at)?;
    match key {
        ThreadKey::Unsent(id) => {
            let unsent = mailbox.unsent(id)?;
            match (&unsent.state, at) {
                (UnsentState::Sending(_), Where::Draft) => {
                    return Some(Plan::Refuse(
                        "not started yet · this waits as the thread's draft".to_owned(),
                    ));
                }
                (UnsentState::Refused(_), Where::Draft) => {
                    return Some(Plan::Refuse(NOT_STARTED.to_owned()));
                }
                _ => {}
            }
        }
        ThreadKey::Remote(thread)
            if at == Where::Draft && mailbox.failed_start(thread).is_some() =>
        {
            return Some(Plan::Refuse(NOT_STARTED.to_owned()));
        }
        _ => {}
    }
    Some(plan(sending, &draft.text, &draft.pasted, &catalog, held))
}

/// What sending a thread's Draft says while its start failed: its opening
/// words are what start it, written again in place.
const NOT_STARTED: &str = "not started · enter on its opening words to write them again";

/// What sending `text` does, read against `catalog`. Tokens that cannot
/// act together refuse it, as does a start whose words name no one host;
/// then a fresh thread or a tangent holds once on tokens nothing knows
/// (`held` says it did); a reply never holds, its unknown tokens being
/// words.
pub(crate) fn plan(
    sending: Sending,
    text: &str,
    pasted: &[Range<usize>],
    catalog: &Catalog<EndpointId>,
    held: bool,
) -> Plan {
    let opening = rho_tokens::opening(text, pasted, catalog);
    if let Some(conflict) = &opening.conflict {
        return Plan::Refuse(conflict.words());
    }
    let host = match sending {
        Sending::Start | Sending::Retry(_) => match rho_tokens::resolve_host(&opening, catalog) {
            Ok(resolved) => Some(resolved),
            Err(unresolved) => return Plan::Refuse(unresolved.words(catalog)),
        },
        _ => None,
    };
    // A retry starts the thread again where it is, its catalog's
    // `opened_from`: words that choose another host refuse it.
    if let (Sending::Retry(_), Some(resolved)) = (sending, &host)
        && Some(resolved.host) != catalog.opened_from
    {
        let alias = |id: Option<EndpointId>| {
            let host = catalog.hosts.iter().find(|host| Some(host.id) == id);
            host.map_or("its host", |host| host.alias.as_str())
        };
        let chose = match &resolved.why {
            Why::Swarm(label) | Why::Workspace(label) => format!(":{label}"),
            _ => format!(":host {}", alias(Some(resolved.host))),
        };
        return Plan::Refuse(format!(
            "a retry stays on {} · start a new thread with {chose}",
            alias(catalog.opened_from)
        ));
    }
    let fresh = matches!(sending, Sending::Start | Sending::Tangent);
    if fresh && !held && !opening.unknown.is_empty() {
        return Plan::Unknown(format!(
            "unknown {} · enter again sends as words",
            opening.unknown.join(" ")
        ));
    }
    let labels = opening
        .labels
        .iter()
        .map(|label| label.name.clone())
        .collect();
    match sending {
        Sending::Start => Plan::Start {
            host: host.expect("a start's host is resolved above").host,
            labels,
            directives: opening.directives,
        },
        Sending::Tangent => Plan::Tangent { labels },
        Sending::Reply => Plan::Reply { labels },
        Sending::Retry(failed) => Plan::Retry {
            failed,
            labels,
            directives: opening.directives,
        },
    }
}

/// `new thread` (`space n`, `alt-n`): an unsent thread opens with a
/// blank Draft, remembering the thread in view it was opened from
/// ([`opened_from`]); from a `🔒` thread it remembers nothing, and nothing
/// of that thread goes with it.
pub(crate) fn new_thread(frame: Frame, mut mailbox: Signal<Mailbox>) {
    let here = frame.here().and_then(|here| ThreadKey::from_address(&here));
    let unsent = {
        let mailbox = mailbox.peek();
        opened_from(&mailbox, here)
    };
    let id = mailbox.write().new_unsent(unsent);
    frame.open(id.address());
}

/// The unsent thread `new thread` opens from the thread `here`: blank,
/// its origin the host's thread it was opened from, which is where it
/// starts when its words name no host and whose workspace label its `:`
/// offers first ([`catalog`]).
pub(crate) fn opened_from(mailbox: &Mailbox, here: Option<ThreadKey>) -> Unsent {
    let origin = match here {
        Some(ThreadKey::Remote(thread)) => Some(thread),
        // From an unsent thread, the thread it was opened from.
        Some(ThreadKey::Unsent(id)) => mailbox.unsent(id).and_then(|unsent| unsent.origin),
        Some(ThreadKey::Local(_)) | None => None,
    };
    Unsent::new(origin, None)
}

/// The label of the workspace `thread` works in, a repository's or a
/// directory's, as the window shows it (`tide@lab` while another host has
/// a `tide`); none for a swarm's thread or one with only plain tags.
fn workspace_of(mailbox: &Mailbox, thread: ThreadId) -> Option<String> {
    let chat = mailbox.chat(thread.host)?;
    chat.labels_of(chat.thread_of(thread.message))
        .iter()
        .find(|name| {
            matches!(
                chat.binding(name),
                Some(LabelBinding::Repo(_) | LabelBinding::Dir(_))
            )
        })
        .map(|name| mailbox.label_shown(thread.host, name))
}

/// `new local thread` (`new note`): a fresh `🔒` thread, which is nothing
/// until its first entry is sent.
pub(crate) fn new_local_thread(frame: Frame) {
    frame.open(LocalThreadId(uuid::Uuid::new_v4()).address());
}

/// `fork thread` from a host's thread, on `under`, a message other than
/// the one it opens with: an unsent tangent under it. It has every label
/// of the thread by being in it (a tangent's labels are its root's), so
/// none is written into its words.
pub(crate) fn fork_remote(
    frame: Frame,
    mut mailbox: Signal<Mailbox>,
    thread: ThreadId,
    under: ThreadId,
) {
    let id = mailbox
        .write()
        .new_unsent(Unsent::new(Some(thread), Some(under)));
    frame.open(id.address());
}

/// `fork thread` from a `🔒` thread: from the entry under the point,
/// `from`, the tangent forked from it, or another `🔒` thread, with its
/// tags, about that entry (`about · …`) ([`rho_local::fork`]).
pub(crate) fn fork_local(frame: Frame, thread: LocalThreadId, from: Option<EntryId>) {
    let fork = {
        let attention = frame.attention();
        rho_local::fork(&attention.peek().marks, thread, from)
    };
    match fork {
        rho_local::Fork::Tangent(tangent) => frame.open(tangent.address()),
        rho_local::Fork::New { fork, writes } => {
            if !writes.is_empty() {
                frame.say(writes);
            }
            frame.open(fork.address());
        }
    }
}

/// Every command that opens a thread to write, everywhere.
pub(crate) fn commands(mailbox: Signal<Mailbox>) -> Vec<rho_gui_frame::Command> {
    use rho_gui_frame::Command;
    vec![
        Command::new(&NEW_THREAD, move |frame, _, _| new_thread(frame, mailbox)).keys("space n"),
        Command::new(&NEW_LOCAL_THREAD, |frame, _, _| new_local_thread(frame)),
    ]
}

use dioxus_native::prelude::{ReadableExt as _, Signal, WritableExt as _};
