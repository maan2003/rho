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
use std::collections::{BTreeSet, HashMap};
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
    Address, Command, Found, FoundText, FoundThread, Frame, Project, ScreenProps, SearchPoint,
    Spelling, System, TextIndex, TextKind, TextPresenter, TextSearch, TextTarget, WRITE_IDEA,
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

    fn find(&self) -> Vec<Found> {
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
        self.mailbox
            .read()
            .claims(marks)
            .into_iter()
            .map(Rc::new)
            .collect()
    }
}

/// Every thread and project `Places` lists, as rho-gui listed them: a
/// thread with its status words and where it is, a project with where
/// and how its agents work. `tide@lab` finds what shows as `tide`.
fn find(mailbox: &Mailbox, rows: &mut Rows) -> Vec<Found> {
    let hosts = mailbox.hosts();
    rows.start(held_projects(mailbox, &hosts));
    let names = ProjectNames::new(
        hosts
            .iter()
            .filter_map(|(endpoint, _)| mailbox.chat(*endpoint)),
    );
    // An idea the outbox holds, under the project it goes to.
    let mut found: Vec<Found> = mailbox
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
        .collect();
    for (host, alias) in &hosts {
        let Some(chat) = mailbox.chat(*host) else {
            continue;
        };
        let mut seen = BTreeSet::new();
        let ids = chat.roots().iter().flat_map(|&root| {
            std::iter::once(root).chain(chat.children(Some(root)).iter().copied())
        });
        for id in ids.filter(|id| seen.insert(*id)) {
            let thread = ThreadId {
                host: *host,
                message: id,
            };
            // A project's row says how its agents work, which moves
            // with no message under it: there are few, so each is made
            // anew.
            if chat.is_project(id) {
                found.extend(row(&names, chat, alias, thread));
                continue;
            }
            let made = rows.row(chat, thread, || row(&names, chat, alias, thread));
            found.extend(made.cloned());
        }
    }
    rows.end();
    found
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

/// Each thread's row as `Places` last made it, with what it was made
/// from. Making a row walks the thread's messages for its status, thousands
/// in a long one, for every thread on every `space f`. A row moves only
/// when something under its thread does ([`HostChat::touched`]: a
/// message, a name, a move), its work does, or the projects it is named
/// under do; so it is made again only then.
#[derive(Default)]
struct Rows {
    projects: HeldProjects,
    threads: HashMap<ThreadId, Row>,
    /// Counts the listings, so that a thread not listed again is let go.
    listing: u64,
}

struct Row {
    touched: ChatSeq,
    work: Option<ThreadWork>,
    /// None for a thread `Places` does not list.
    found: Option<Found>,
    /// The listing that last asked for it.
    listing: u64,
}

impl Rows {
    /// Starts a listing under `projects`: every row made before goes if
    /// the projects moved.
    fn start(&mut self, projects: HeldProjects) {
        if self.projects != projects {
            self.projects = projects;
            self.threads.clear();
        }
        self.listing += 1;
    }

    /// The row of `thread`, as made before if nothing it is made from
    /// moved since, or by `make`.
    fn row(
        &mut self,
        chat: &HostChat,
        thread: ThreadId,
        make: impl FnOnce() -> Option<Found>,
    ) -> Option<&Found> {
        let (touched, work) = (chat.touched(thread.message), chat.work(thread.message));
        let row = match self.threads.entry(thread) {
            Entry::Occupied(entry) => {
                let row = entry.into_mut();
                if row.touched != touched || row.work != work {
                    *row = Row {
                        touched,
                        work,
                        found: make(),
                        listing: 0,
                    };
                }
                row
            }
            Entry::Vacant(entry) => entry.insert(Row {
                touched,
                work,
                found: make(),
                listing: 0,
            }),
        };
        row.listing = self.listing;
        row.found.as_ref()
    }

    /// Ends a listing: the threads it did not ask for are let go.
    fn end(&mut self) {
        let listing = self.listing;
        self.threads.retain(|_, row| row.listing == listing);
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
    use rho_agent_types::{Address as From, ChatEvent, ChatRecord, ContentPart, UnixMs, Voice};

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

    #[test]
    fn a_row_is_made_again_only_when_its_thread_its_work_or_the_projects_moved() {
        let host = EndpointId([7; 32]);
        let mut chat = HostChat::default();
        chat.tell(&posted(1, None, From::User, "clock drift"));
        chat.tell(&posted(2, Some(1), From::User, "first word"));
        chat.tell(&posted(3, None, From::User, "another thread"));
        let thread = |n| ThreadId {
            host,
            message: id(n),
        };
        let mut rows = Rows::default();
        // What each row says, as made now: the thread's number, and how
        // many times it was made.
        let made = std::cell::Cell::new(0);
        let list = |chat: &HostChat, rows: &mut Rows, projects: HeldProjects| {
            rows.start(projects);
            let made = [1, 3].map(|n| {
                rows.row(chat, thread(n), || {
                    made.set(made.get() + 1);
                    Some(Found {
                        address: thread(n).address(),
                        title: format!("{n} made {}", made.get()),
                        description: String::new(),
                        thread: None,
                        recency: 0,
                        also: Vec::new(),
                    })
                })
                .map(|found| found.title.clone())
                .unwrap_or_default()
            });
            rows.end();
            made
        };
        let none = HeldProjects::new();
        assert_eq!(
            list(&chat, &mut rows, none.clone()),
            ["1 made 1", "3 made 2"]
        );
        assert_eq!(
            list(&chat, &mut rows, none.clone()),
            ["1 made 1", "3 made 2"],
            "nothing moved: nothing is made again"
        );
        // A message in thread 1: it alone is made again.
        chat.tell(&posted(4, Some(1), From::User, "second word"));
        assert_eq!(
            list(&chat, &mut rows, none.clone()),
            ["1 made 3", "3 made 2"]
        );
        // Thread 3's work moves.
        chat.set_work(vec![(id(3), ThreadWork::Working)]);
        assert_eq!(
            list(&chat, &mut rows, none.clone()),
            ["1 made 3", "3 made 4"]
        );
        // A project is renamed: every row says where it is again.
        let renamed = vec![(host, "lab".to_owned(), vec![(id(9), "tide".to_owned())])];
        assert_eq!(
            list(&chat, &mut rows, renamed.clone()),
            ["1 made 5", "3 made 6"]
        );
        assert_eq!(list(&chat, &mut rows, renamed), ["1 made 5", "3 made 6"]);
    }
}
