//! Chat in rho-gui: the threads on every attached host, one thread
//! top to bottom with its draft at the bottom, and replies sent through
//! the outbox (`product/chat.md`).
//!
//! The system owns four kinds of place: `threads:`, the list of every
//! thread, newest first; `thread:<endpoint>/<message>`, one thread;
//! `chat:idea`, the idea being written (`idea`); and
//! `pending-idea:<id>`, an idea sent that has no thread yet (`pending`).
//! It makes the one [`Mailbox`] and publishes it at the root as a
//! `Signal<Mailbox>`, for the systems that read the mail (the desk's
//! cards, the agents' asks).
//!
//! The mail copy on disk can be hundreds of megabytes; folding it takes
//! seconds. So the mailbox opens with what hosts need to attach
//! (`Mailbox::start`), the window draws at once, the logs are folded on a
//! thread of their own, and the screens say `reading the mail…` until
//! they are in.

mod idea;
mod list;
mod pending;
mod projects;
mod thread;
mod view;

use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use dioxus_native::prelude::dioxus_vdom::ReactiveContext;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agent_types::{
    ChatSeq, EndpointId, MessageId, ProjectConfig, ProjectMode, Revision, ThreadWork,
};
use rho_chat::fold::HostChat;
use rho_chat::mailbox::{Delivery, Mailbox, Said, idea_title};
use rho_chat::names::ProjectNames;
use rho_chat::stream::MailEvent;
use rho_chat::{PendingIdeaId, ThreadId};
use rho_dealer::{Addressed as _, Claim, Marks};
use rho_gui_frame::{
    Address, Command, Finds, Found, FoundText, FoundThread, Frame, Project, ScreenProps,
    SearchPoint, Spelling, System, TextIndex, TextKind, TextPresenter, TextSearch, TextTarget,
    WRITE_IDEA,
};

/// The list of every thread.
pub const THREADS: &str = "threads";

/// The address of the thread list.
pub fn threads() -> Address {
    Address::new(THREADS, "")
}

/// Makes the chat system; a [`rho_gui_frame::Make`].
pub fn make(frame: Frame) -> Rc<dyn System> {
    let (mailbox, unread, events) =
        Mailbox::start(frame.db()).expect("the mail copy opens: the database is the window's");
    let mailbox = Signal::new(mailbox);
    frame.publish(mailbox);
    let wanted = idea::Wanted(Signal::new(None));
    frame.publish(wanted);
    frame.publish(thread::Lefts::default());
    let (folded, logs) = futures::channel::oneshot::channel();
    std::thread::Builder::new()
        .name("rho-gui mail".into())
        .spawn(move || {
            let started = std::time::Instant::now();
            let read = unread.read();
            tracing::info!(took = ?started.elapsed(), "the mail is folded");
            let _ = folded.send(read);
        })
        .expect("a thread to fold the mail on");
    spawn(async move {
        let Ok(logs) = logs.await else {
            return;
        };
        let mut held = mailbox;
        held.write().read_in(logs);
        pump(mailbox, events).await;
    });
    spawn(tell(frame, mailbox));
    Rc::new(Chat {
        mailbox,
        wanted,
        frame,
        rows: RefCell::default(),
    })
}

struct Chat {
    mailbox: Signal<Mailbox>,
    wanted: idea::Wanted,
    frame: Frame,
    /// The rows `Places` listed last.
    rows: RefCell<Rows>,
}

/// Says what came of what the user sent, whichever system sent it: an
/// idea that is a thread now takes the place of the idea among the
/// places.
async fn tell(frame: Frame, mut mailbox: Signal<Mailbox>) {
    let (watch, mut moved) = ReactiveContext::new();
    loop {
        if watch.reset_and_run_in(|| mailbox.read().has_said()) {
            let said = mailbox.write().take_said();
            for said in said {
                match said {
                    Said::IdeaPosted {
                        idea,
                        thread,
                        project,
                        text,
                    } => {
                        frame.replace(&idea.address(), thread.address());
                        let idea = idea_title(&text);
                        let project = mailbox.peek().project_address(project);
                        frame.echo(match project {
                            Some(project) => format!("sent to {project}: {idea}"),
                            None => format!("sent: {idea}"),
                        });
                    }
                    Said::Refused { idea, reason } => {
                        let what = if idea { "idea" } else { "reply" };
                        frame.echo(format!(
                            "{what} not sent: {}",
                            rho_agent_types::one_line(&reason)
                        ));
                    }
                }
            }
        }
        if moved.next().await.is_none() {
            return;
        }
    }
}

pub static OPEN_THREADS: Spelling = Spelling {
    name: "open threads",
    aliases: &[("threads", 9), ("list threads", 8), ("chats", 5)],
    argument: None,
};

/// Every command the chat system spells, for a test that ranks all systems'
/// together.
pub static SPELLINGS: &[&Spelling] = &[
    &OPEN_THREADS,
    &thread::REPLY_PRIVATELY,
    &pending::WRITE_IDEA_AGAIN,
    &thread::commands::QUOTE_MESSAGE,
    &thread::commands::WRITE_REPLY_AGAIN,
    &thread::commands::SEND_MESSAGE,
    &thread::commands::FORK_THREAD,
    &thread::commands::OPEN_UNDER_CURSOR,
    &projects::NEW_PROJECT,
    &projects::RENAME_PROJECT,
    &projects::RETIRE_PROJECT,
    &projects::SET_PROJECT_MODE,
    &projects::SET_PROJECT_PLACE,
    &projects::SET_PROJECT_RUNTIME,
];

impl System for Chat {
    fn kinds(&self) -> &'static [&'static str] {
        &[THREADS, ThreadId::KIND, idea::KIND, PendingIdeaId::KIND]
    }

    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        if address.kind() == THREADS {
            return Some(list::Threads);
        }
        if *address == idea::address() {
            return Some(idea::Idea);
        }
        if PendingIdeaId::from_address(address).is_some() {
            return Some(pending::Pending);
        }
        ThreadId::from_address(address)?;
        Some(thread::Thread)
    }

    fn css(&self) -> &'static str {
        include_str!("chat.css")
    }

    /// Reading the mail subscribes: a list that names a message, such as
    /// `Notes` naming what a private reply is about, names it again once
    /// the mail is read in.
    fn title(&self, address: &Address) -> Option<String> {
        if address.kind() == THREADS {
            return Some("threads".to_owned());
        }
        if *address == idea::address() {
            return Some("idea".to_owned());
        }
        if let Some(id) = PendingIdeaId::from_address(address) {
            return pending::title(&self.mailbox.read(), id);
        }
        let id = ThreadId::from_address(address)?;
        self.mailbox.read().chat(id.host)?.name(id.message)
    }

    fn streams(
        &self,
        host: HostId,
        name: &str,
        endpoint: Option<EndpointId>,
        link: &Link,
    ) -> Vec<Arc<dyn HostStream>> {
        let mut mailbox = self.mailbox;
        mailbox.write().streams(host, name, endpoint, link)
    }

    /// The host's mail goes, and with it the screens of its threads.
    fn detached(&self, host: HostId) {
        let mut mailbox = self.mailbox;
        let Some(endpoint) = mailbox.write().detached(host) else {
            return;
        };
        for address in self.frame.recent() {
            if ThreadId::from_address(&address).is_some_and(|id| id.host == endpoint) {
                self.frame.close_place(&address);
            }
        }
    }

    /// A message is read in its thread: under its parent, or its own
    /// when it opens a thread of a project.
    fn shown_in(&self, address: &Address) -> Option<Address> {
        let id = ThreadId::from_address(address)?;
        let mailbox = self.mailbox.read();
        let chat = mailbox.chat(id.host)?;
        let parent = chat.message(id.message)?.parent?;
        let message = match chat.is_project(parent) {
            true => id.message,
            false => parent,
        };
        Some(
            ThreadId {
                host: id.host,
                message,
            }
            .address(),
        )
    }

    /// A thread is in the project at its root, by the name the window
    /// calls it; a project's own thread is in itself.
    fn project(&self, address: &Address) -> Option<Project> {
        let mailbox = self.mailbox.peek();
        let Some(id) = PendingIdeaId::from_address(address) else {
            return view::project(&mailbox, address);
        };
        let (project, _) = mailbox.pending_idea(id)?;
        let project = idea::project_at(&mailbox, project)?;
        Some(Project {
            address: project.thread.address(),
            name: project.name,
        })
    }

    /// A thread lives on the host whose log holds it; an idea not yet a
    /// thread, on its project's.
    fn host(&self, address: &Address) -> Option<HostId> {
        let mailbox = self.mailbox.peek();
        let endpoint = match PendingIdeaId::from_address(address) {
            Some(id) => mailbox.pending_idea(id)?.0.host,
            None => ThreadId::from_address(address)?.host,
        };
        mailbox.host_of(endpoint)
    }

    fn commands(&self, frame: Frame) -> Vec<Command> {
        let (mailbox, wanted) = (self.mailbox, self.wanted);
        let mut commands = vec![
            Command::new(&OPEN_THREADS, |frame, _, _| frame.open(threads())),
            Command::new(&WRITE_IDEA, move |frame, _, _| {
                idea::write(frame, mailbox, wanted)
            })
            .keys("ctrl-alt-m"),
        ];
        commands.extend(projects::commands(self.mailbox, frame));
        commands
    }

    fn find(&self) -> Finds {
        find(&self.mailbox.peek(), &mut self.rows.borrow_mut())
    }

    /// The words of every host's messages, and the draft of the thread in
    /// view.
    fn text_sources(&self, search: &mut TextSearch, current: Option<&Address>) {
        if !search.includes(TextKind::Chat) {
            return;
        }
        let mailbox = self.mailbox.peek();
        if let Some(current) = current
            && let Some(thread) = ThreadId::from_address(current)
        {
            let mut draft = TextIndex::default();
            let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
            draft.update((), mailbox.draft(thread).to_owned(), now);
            search.add_draft(&draft, &(), current.clone());
        }
        for (host, _) in mailbox.hosts() {
            if let Some(chat) = mailbox.chat(host) {
                search.add(chat.text().clone(), move |message| TextTarget::Message {
                    host,
                    message,
                });
            }
        }
    }

    /// A message's words are found in the thread it is read in, named
    /// with the thread's subject and its project's address; a draft's in
    /// its thread.
    fn text_presenter(&self) -> Option<TextPresenter<'_>> {
        let mailbox = self.mailbox.peek();
        let names = ProjectNames::new(
            mailbox
                .hosts()
                .iter()
                .filter_map(|(endpoint, _)| mailbox.chat(*endpoint)),
        );
        let aliases: HashMap<EndpointId, String> = mailbox.hosts().into_iter().collect();
        let mut threads: HashMap<ThreadId, (Address, String)> = HashMap::new();
        Some(Box::new(move |hit| {
            let (host, message) = match &hit.target {
                TextTarget::Draft(address) => {
                    ThreadId::from_address(address)?;
                    return Some(FoundText {
                        address: address.clone(),
                        title: "Draft".into(),
                        line: hit.line().to_owned(),
                        point: SearchPoint::Draft(hit.row),
                    });
                }
                &TextTarget::Message { host, message } => (host, message),
                TextTarget::Note(_) => return None,
            };
            let chat = mailbox.chat(host)?;
            if !hit.is_from(chat.text(), &message) {
                return None;
            }
            let thread = chat.subthread_of(message);
            // A project root is no place to read.
            if chat.is_project(thread) {
                return None;
            }
            let thread = ThreadId {
                host,
                message: thread,
            };
            let (owner, title) = match threads.entry(thread) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let subject = chat.name(chat.thread_of(thread.message))?;
                    let project = context(&names, chat, &aliases[&host], thread.message);
                    let title = match project.is_empty() {
                        true => format!("Message · {subject}"),
                        false => format!("Message · {subject} · {project}"),
                    };
                    entry.insert((thread.address(), title))
                }
            };
            Some(FoundText {
                address: owner.clone(),
                title: title.clone(),
                line: hit.line().to_owned(),
                point: SearchPoint::Message {
                    message: ThreadId { host, message }.address(),
                    line: hit.row,
                },
            })
        }))
    }

    fn claims(&self, marks: &Marks) -> Vec<Rc<Claim>> {
        self.mailbox.read().claims(marks)
    }
}

/// Every thread and project `Places` lists, as rho-gui listed them: a
/// thread with its status words and where it is, a project with where
/// and how its agents work. `tide@lab` finds what shows as `tide`.
fn find(mailbox: &Mailbox, rows: &mut Rows) -> Finds {
    let hosts = mailbox.hosts();
    let projects = held_projects(mailbox, &hosts);
    let reread = hosts.iter().any(|(host, _)| {
        mailbox
            .chat(*host)
            .zip(rows.hosts.get(host))
            .is_some_and(|(chat, kept)| chat.head < kept.head)
    });
    let every = reread || rows.projects.as_ref() != Some(&projects);
    if every {
        *rows = Rows {
            projects: Some(projects),
            ..Rows::default()
        };
    }
    let names = ProjectNames::new(
        hosts
            .iter()
            .filter_map(|(endpoint, _)| mailbox.chat(*endpoint)),
    );
    // An idea the outbox holds, under the project it goes to.
    let mut listed: Vec<Rc<Found>> = mailbox
        .pending_ideas()
        .map(|(id, project, outgoing)| Found {
            address: id.address(),
            title: idea_title(&rho_agent_types::content_text(&outgoing.content)),
            description: mailbox.project_address(project).unwrap_or_default(),
            thread: Some(FoundThread {
                status: Some(pending::status(&outgoing.state).to_owned()),
                work: None,
            }),
            recency: outgoing.at.0,
            also: Vec::new(),
        })
        .map(Rc::new)
        .collect();
    let ideas: HashSet<Address> = listed.iter().map(|idea| idea.address.clone()).collect();
    let mut gone: Vec<Address> = rows.ideas.difference(&ideas).cloned().collect();
    rows.ideas = ideas;
    for (host, alias) in &hosts {
        let Some(chat) = mailbox.chat(*host) else {
            continue;
        };
        match rows.hosts.entry(*host) {
            Entry::Occupied(kept) => {
                kept.into_mut()
                    .moved(&names, chat, *host, alias, &mut listed, &mut gone)
            }
            Entry::Vacant(new) => {
                new.insert(HostRows::default())
                    .every(&names, chat, *host, alias, &mut listed)
            }
        }
    }
    match every {
        true => Finds::Every(listed),
        false => Finds::Moved { listed, gone },
    }
}

/// The row of `thread` on the host `alias` names, if `Places` lists it.
fn row(names: &ProjectNames, chat: &HostChat, alias: &str, thread: ThreadId) -> Option<Found> {
    let id = thread.message;
    let mail = chat.message(id)?;
    if mail.revision == Revision::Deleted || chat.agent_only(id) {
        return None;
    }
    let subject = chat.name(id)?;
    let project = context(names, chat, alias, id);
    let qualified = chat
        .project(chat.root_of(id))
        .map(|held| rho_chat::names::qualified(&held.name, alias))
        .filter(|qualified| *qualified != project);
    let address = thread.address();
    Some(if chat.is_project(id) {
        // A project row says where and how its agents work.
        Found {
            address,
            title: project,
            description: chat
                .project(id)
                .map(|held| project_details(&held.config))
                .unwrap_or_default(),
            thread: None,
            recency: 0,
            also: qualified.into_iter().collect(),
        }
    } else {
        let (words, latest) = chat.thread_activity(id);
        Found {
            address,
            title: subject,
            description: project,
            thread: Some(FoundThread {
                status: words,
                work: chat.work(id),
            }),
            recency: latest.map_or(0, |at| at.0),
            also: qualified.into_iter().collect(),
        }
    })
}

/// Every held host's projects by name, under the host's alias: what a
/// thread's row says of where it is.
type HeldProjects = Vec<(EndpointId, String, Vec<(MessageId, String)>)>;

fn held_projects(mailbox: &Mailbox, hosts: &[(EndpointId, String)]) -> HeldProjects {
    hosts
        .iter()
        .map(|(host, alias)| {
            let projects = mailbox.chat(*host).map_or_else(Vec::new, |chat| {
                chat.projects()
                    .map(|project| (project.id.0, project.name))
                    .collect()
            });
            (*host, alias.clone(), projects)
        })
        .collect()
}

/// Every thread's row as `Places` last took it. Making a row walks the
/// thread's messages for its status, thousands in a long one, for every
/// thread on every `space f`; so a listing makes again only the rows of
/// threads something moved under since ([`HostChat::touched_since`]: a
/// message, a name, a move) and of those whose work moved, which the host
/// says whole ([`HostChat::works`]). Every row is made again when the
/// projects rows are named under move, or a host's log is read again from
/// the start.
#[derive(Default)]
struct Rows {
    /// The projects the rows were named under; none before the first
    /// listing.
    projects: Option<HeldProjects>,
    hosts: HashMap<EndpointId, HostRows>,
    /// The ideas the outbox held, which are listed every time.
    ideas: HashSet<Address>,
}

/// One host's rows, as of a point in its log.
#[derive(Default)]
struct HostRows {
    /// The newest record the rows were made from.
    head: ChatSeq,
    work: BTreeMap<MessageId, ThreadWork>,
    /// The threads listed.
    listed: HashSet<MessageId>,
}

impl HostRows {
    /// Makes every thread's row.
    fn every(
        &mut self,
        names: &ProjectNames,
        chat: &HostChat,
        host: EndpointId,
        alias: &str,
        listed: &mut Vec<Rc<Found>>,
    ) {
        // A root has no parent, so no id comes twice.
        let ids = chat.roots().iter().flat_map(|&root| {
            std::iter::once(root).chain(chat.children(Some(root)).iter().copied())
        });
        for id in ids {
            let thread = ThreadId { host, message: id };
            if let Some(found) = row(names, chat, alias, thread) {
                self.listed.insert(id);
                listed.push(Rc::new(found));
            }
        }
        self.head = chat.head;
        self.work = chat.works().collect();
    }

    /// Makes again the rows that moved since, and says which threads are
    /// no longer listed.
    fn moved(
        &mut self,
        names: &ProjectNames,
        chat: &HostChat,
        host: EndpointId,
        alias: &str,
        listed: &mut Vec<Rc<Found>>,
        gone: &mut Vec<Address>,
    ) {
        let mut again: BTreeSet<MessageId> = chat.touched_since(self.head).collect();
        let work: BTreeMap<_, _> = chat.works().collect();
        if work != self.work {
            again.extend(
                work.iter()
                    .filter(|(id, work)| self.work.get(id) != Some(work))
                    .map(|(id, _)| *id),
            );
            again.extend(self.work.keys().filter(|id| !work.contains_key(id)));
            self.work = work;
        }
        // A project's row says how its agents work, which moves with no
        // message under it: there are few, so each is made anew.
        again.extend(chat.projects().map(|project| project.id.0));
        for id in again {
            let thread = ThreadId { host, message: id };
            // A thread is listed if it is a root or under one.
            let shallow = chat.message(id).is_some_and(|mail| {
                mail.parent
                    .is_none_or(|parent| chat.message(parent).is_some_and(|up| up.parent.is_none()))
            });
            match shallow.then(|| row(names, chat, alias, thread)).flatten() {
                Some(found) => {
                    self.listed.insert(id);
                    listed.push(Rc::new(found));
                }
                None => {
                    if self.listed.remove(&id) {
                        gone.push(thread.address());
                    }
                }
            }
        }
        self.head = chat.head;
    }
}

/// Where a thread is: the address of the project above it, or the host
/// for a thread in no project.
fn context(names: &ProjectNames, chat: &HostChat, alias: &str, thread: MessageId) -> String {
    chat.project(chat.root_of(thread)).map_or_else(
        || alias.to_owned(),
        |project| names.address(&project.name, alias),
    )
}

/// Where and how a project's agents work: `on rho · one agent · sol-medium`.
fn project_details(config: &ProjectConfig) -> String {
    let mode = match config.mode {
        ProjectMode::One => "one agent",
        ProjectMode::PerIdea => "per idea",
    };
    format!("on {} · {mode} · {}", config.place.label(), config.runtime)
}

/// Hands every host's session events to the mailbox, and sends what they
/// free.
async fn pump(
    mut mailbox: Signal<Mailbox>,
    mut events: futures::channel::mpsc::UnboundedReceiver<MailEvent>,
) {
    while let Some(event) = events.next().await {
        let delivery = mailbox.write().heard(event);
        if let Some(delivery) = delivery {
            deliver(mailbox, delivery);
        }
    }
}

/// Waits for a post's answer and hands it back, then sends the next.
pub(crate) fn deliver(mut mailbox: Signal<Mailbox>, delivery: Delivery) {
    spawn(async move {
        let Delivery { endpoint, answer } = delivery;
        let answer = answer.await;
        let next = mailbox.write().delivered(endpoint, answer);
        if let Some(next) = next {
            deliver(mailbox, next);
        }
    });
}

/// The mailbox the system published, from a component under the root.
pub(crate) fn use_mailbox() -> Signal<Mailbox> {
    let frame = rho_gui_frame::use_frame();
    use_hook(move || {
        frame
            .published::<Signal<Mailbox>>()
            .expect("the chat system publishes the mailbox when it is made")
    })
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{
        Address as From, ChatEvent, ChatRecord, ContentPart, ProjectId, UnixMs, Voice,
    };

    use super::*;

    fn id(n: u64) -> MessageId {
        MessageId(ChatSeq(n))
    }

    fn posted(seq: u64, parent: Option<u64>, from: From, text: &str) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq),
            event: ChatEvent::Posted {
                parent: parent.map(id),
                retry_of: None,
                thread_reply: None,
                from,
                voice: Voice::Message,
                content: vec![ContentPart::Text { text: text.into() }],
            },
        }
    }

    fn record(seq: u64, event: ChatEvent) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq),
            event,
        }
    }

    /// Lists through each step what a listing made anew lists: rows made
    /// again only where something moved, gone where a thread is no longer
    /// listed. Each step stands for a way a row moves.
    #[test]
    fn the_rows_that_moved_list_what_every_row_lists() {
        let host = EndpointId([7; 32]);
        let names = |chat: &HostChat| ProjectNames::new([chat]);
        let fresh = |chat: &HostChat| {
            let mut listed = Vec::new();
            HostRows::default().every(&names(chat), chat, host, "lab", &mut listed);
            let mut fresh: Vec<Found> = listed.into_iter().map(|found| (*found).clone()).collect();
            fresh.sort_by(|a, b| a.address.cmp(&b.address));
            fresh
        };
        let mut chat = HostChat::default();
        chat.tell(&posted(1, None, From::User, "tide"));
        chat.tell(&record(
            2,
            ChatEvent::Project {
                project: ProjectId(id(1)),
                config: ProjectConfig {
                    place: rho_agent_types::ProjectPlace::parse("~/src/tide").unwrap(),
                    mode: ProjectMode::One,
                    runtime: rho_agent_types::RuntimeLabel::default(),
                },
            },
        ));
        chat.tell(&posted(3, Some(1), From::User, "clock drift"));
        chat.tell(&posted(4, Some(1), From::User, "lint the docs"));
        chat.tell(&posted(5, Some(3), From::User, "first word"));
        let mut kept = HostRows::default();
        let mut listing: BTreeMap<Address, Found> = BTreeMap::new();
        let mut listed = Vec::new();
        kept.every(&names(&chat), &chat, host, "lab", &mut listed);
        listing.extend(
            listed
                .into_iter()
                .map(|found| (found.address.clone(), (*found).clone())),
        );
        let mut step = |chat: &HostChat, what: &str| {
            let (mut listed, mut gone) = (Vec::new(), Vec::new());
            kept.moved(&names(chat), chat, host, "lab", &mut listed, &mut gone);
            for address in &gone {
                assert!(
                    listing.remove(address).is_some(),
                    "{what}: {address} was listed"
                );
            }
            let made: Vec<String> = listed.iter().map(|found| found.title.clone()).collect();
            listing.extend(
                listed
                    .into_iter()
                    .map(|found| (found.address.clone(), (*found).clone())),
            );
            assert_eq!(
                listing.values().cloned().collect::<Vec<_>>(),
                fresh(chat),
                "{what}"
            );
            made
        };
        assert_eq!(
            step(&chat, "nothing moved"),
            ["tide"],
            "only the project's row"
        );
        chat.tell(&posted(6, Some(3), From::User, "second word"));
        assert_eq!(step(&chat, "a message"), ["tide", "clock drift"]);
        chat.tell(&posted(7, Some(5), From::User, "deep down"));
        step(&chat, "a reply under a message");
        chat.tell(&record(
            8,
            ChatEvent::Named {
                thread: id(4),
                name: "Lint the docs again".into(),
            },
        ));
        step(&chat, "a name");
        chat.set_work(vec![(id(4), ThreadWork::Working)]);
        assert_eq!(step(&chat, "work starts"), ["tide", "Lint the docs again"]);
        chat.set_work(Vec::new());
        assert_eq!(step(&chat, "work ends"), ["tide", "Lint the docs again"]);
        chat.tell(&record(
            9,
            ChatEvent::Reparented {
                message: id(4),
                parent: Some(id(3)),
            },
        ));
        step(&chat, "a thread moved under another goes");
        chat.tell(&record(
            10,
            ChatEvent::Reparented {
                message: id(4),
                parent: Some(id(1)),
            },
        ));
        step(&chat, "and comes back");
        chat.tell(&record(11, ChatEvent::Deleted { message: id(3) }));
        step(&chat, "a deleted thread goes");
    }
}
