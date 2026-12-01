//! How words a thread's Draft holds go out (`chat.flow Start a thread`):
//! what the hosts offer the tokens in them ([`catalog`]), what a send
//! does with them ([`plan`]), and the commands that open a thread to
//! write: `new thread` (`ctrl-alt-m`, `i` on the Desk), `new local
//! thread`, and `fork thread`.
//!
//! A `🔒` local thread has no catalog: its tokens never complete, route
//! or start anything, and nothing here sends its words.

use std::ops::Range;

use rho_agent_types::{Directives, EndpointId, LabelBinding, LabelName, MessageId};
use rho_chat::draft::{Draft, LocalDraft, Unsent, UnsentState};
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

/// What the tokens in `key`'s Draft are read against: every attached host
/// for a fresh thread or a reply to a start the host refused, which reads
/// as a start does so words that would choose another host are seen to
/// (and refused, [`plan`]); the thread's own for a reply or a tangent. The
/// value directives act in a fresh thread and in a retry. A reply only
/// tags: of its host's labels it knows the plain tags alone, so a
/// workspace or swarm label in it is a word and never a second workspace
/// or swarm on the thread. A `🔒` thread has none.
pub(crate) fn catalog(mailbox: &Mailbox, key: ThreadKey) -> Option<Catalog<EndpointId>> {
    match key {
        ThreadKey::Local(_) => None,
        ThreadKey::Remote(thread) if mailbox.failed_start(thread).is_some() => Some(Catalog {
            hosts: attached(mailbox),
            opened_from: Some(thread.host),
            directives: true,
        }),
        ThreadKey::Remote(thread) => {
            let mut hosts: Vec<_> = host(mailbox, thread.host).into_iter().collect();
            for host in &mut hosts {
                host.labels
                    .retain(|(_, binding)| *binding == LabelBinding::Tag);
            }
            Some(Catalog {
                hosts,
                opened_from: Some(thread.host),
                directives: false,
            })
        }
        ThreadKey::Unsent(id) => {
            let unsent = mailbox.unsent(id)?;
            Some(match unsent.under {
                Some(under) => Catalog {
                    hosts: host(mailbox, under.host).into_iter().collect(),
                    opened_from: Some(under.host),
                    directives: false,
                },
                None => Catalog {
                    hosts: attached(mailbox),
                    opened_from: unsent.origin.map(|origin| origin.host),
                    directives: true,
                },
            })
        }
    }
}

/// What sending a Draft is, by its thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sending {
    /// A fresh thread's opening.
    Start,
    /// A forked tangent's first words, under its message.
    Tangent,
    /// A reply in a host's thread.
    Reply,
    /// A reply to a start its host refused, `failed`: it starts again.
    Retry(MessageId),
}

impl Sending {
    pub(crate) fn of(mailbox: &Mailbox, key: ThreadKey) -> Option<Self> {
        match key {
            ThreadKey::Local(_) => None,
            ThreadKey::Remote(thread) => Some(match mailbox.failed_start(thread) {
                Some(failed) => Self::Retry(failed),
                None => Self::Reply,
            }),
            ThreadKey::Unsent(id) => Some(match mailbox.unsent(id)?.under {
                Some(_) => Self::Tangent,
                None => Self::Start,
            }),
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

/// What sending `key`'s Draft, `draft`, does (`held`: the user was told
/// of its unknown tokens on this very text). An unsent thread holding
/// only what it was opened with starts nothing, nor does one already on
/// its way, whose Draft waits to be its thread's.
pub(crate) fn plan_of(
    mailbox: &Mailbox,
    key: ThreadKey,
    draft: &Draft,
    held: bool,
) -> Option<Plan> {
    let sending = Sending::of(mailbox, key)?;
    let catalog = catalog(mailbox, key)?;
    if let ThreadKey::Unsent(id) = key {
        let unsent = mailbox.unsent(id)?;
        if unsent.state != UnsentState::Writing {
            return Some(Plan::Refuse(
                "not started yet · this waits as the thread's draft".to_owned(),
            ));
        }
        if unsent.is_empty() {
            return Some(Plan::Refuse(format!(
                "nothing written beside {}",
                unsent.carried.trim()
            )));
        }
    }
    Some(plan(sending, &draft.text, &draft.pasted, &catalog, held))
}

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

/// `new thread` (`ctrl-alt-m`): an unsent thread opens, carrying the
/// repository and directory labels of the thread in view, as the window
/// shows them (`:tide@lab` while another host has a `:tide`), so it
/// starts where that one works; from a `🔒` thread it carries nothing, and
/// nothing of that thread goes with it.
pub(crate) fn new_thread(frame: Frame, mut mailbox: Signal<Mailbox>) {
    let here = frame.here().and_then(|here| ThreadKey::from_address(&here));
    let unsent = {
        let mailbox = mailbox.peek();
        opened_from(&mailbox, here)
    };
    let id = mailbox.write().new_unsent(unsent);
    frame.open(id.address());
}

/// The unsent thread `new thread` opens from the thread `here`.
pub(crate) fn opened_from(mailbox: &Mailbox, here: Option<ThreadKey>) -> Unsent {
    match here {
        Some(ThreadKey::Remote(thread)) => {
            let carried = mailbox.chat(thread.host).map_or_else(String::new, |chat| {
                let labels: Vec<_> = chat
                    .labels_of(chat.thread_of(thread.message))
                    .iter()
                    .filter_map(|name| {
                        let binding = chat.binding(name)?.clone();
                        Some((mailbox.label_shown(thread.host, name), binding))
                    })
                    .collect();
                rho_tokens::carried_labels(&labels)
            });
            Unsent::new(carried, Some(thread), None)
        }
        // From an unsent thread, what its own thread carries: a fork's
        // swarms stay with the fork.
        Some(ThreadKey::Unsent(id)) => opened_from(
            mailbox,
            mailbox
                .unsent(id)
                .and_then(|unsent| unsent.origin)
                .map(ThreadKey::Remote),
        ),
        Some(ThreadKey::Local(_)) | None => Unsent::new(String::new(), None, None),
    }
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
        .new_unsent(Unsent::new(String::new(), Some(thread), Some(under)));
    frame.open(id.address());
}

/// `fork thread` from a `🔒` thread: another `🔒` thread, with its tags;
/// from the entry under the point, `from`, its Draft quotes it and the
/// fork is about it (`about · …`).
pub(crate) fn fork_local(
    frame: Frame,
    mut mailbox: Signal<Mailbox>,
    thread: LocalThreadId,
    from: Option<(EntryId, String)>,
) {
    let fork = LocalThreadId(uuid::Uuid::new_v4());
    let tags = {
        let attention = frame.attention();
        let marks = &attention.peek().marks;
        rho_local::thread(marks, thread).map_or_else(Vec::new, |thread| thread.tags)
    };
    let mut writes = Vec::new();
    if !tags.is_empty() {
        writes.push(rho_local::tag(fork, tags));
    }
    if let Some((entry, _)) = &from {
        writes.push(rho_local::forked(fork, *entry));
    }
    if !writes.is_empty() {
        frame.say(writes);
    }
    if let Some((_, quoted)) = from {
        let mut text: String = quoted.lines().map(|line| format!("> {line}\n")).collect();
        text.push('\n');
        mailbox.write().set_local_draft(
            fork,
            LocalDraft {
                draft: Draft {
                    text,
                    pasted: Vec::new(),
                    images: Vec::new(),
                },
                editing: None,
            },
        );
    }
    frame.open(fork.address());
}

/// Every command that opens a thread to write, everywhere.
pub(crate) fn commands(mailbox: Signal<Mailbox>) -> Vec<rho_gui_frame::Command> {
    use rho_gui_frame::Command;
    vec![
        Command::new(&NEW_THREAD, move |frame, _, _| new_thread(frame, mailbox)).keys("ctrl-alt-m"),
        Command::new(&NEW_LOCAL_THREAD, |frame, _, _| new_local_thread(frame)),
    ]
}

use dioxus_native::prelude::{ReadableExt as _, Signal, WritableExt as _};
