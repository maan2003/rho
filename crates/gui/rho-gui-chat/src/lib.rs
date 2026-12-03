//! Chat in rho-gui: the threads on every attached host, those this device
//! is writing that no host has yet, and the user's `🔒` local ones, each
//! read on one screen top to bottom under its draft (`product/chat.md`,
//! `product/notes.md`).
//!
//! The system owns one thread at `thread:<endpoint>/<message>`,
//! `unsent:<id>` or `note:<id>` ([`key::ThreadKey`]); `labeled:<endpoint>/
//! <name>`, a host's label, which has no screen: choosing it narrows
//! `Places` to the threads it tags ([`labels`]); and a model's cause card,
//! `stuck:<provider>/<trouble>`, which has none either: it opens the
//! thread it holds up that was written in last. `Places` is where every
//! thread is found. It makes the one [`Mailbox`] and
//! publishes it at the root as a `Signal<Mailbox>`, for the systems that
//! read the mail (the desk's cards, the agents' asks).
//!
//! The mail copy on disk can be hundreds of megabytes; folding it takes
//! seconds. So the mailbox opens with what hosts need to attach
//! (`Mailbox::start`) as soon as the database does ([`read`]), the logs
//! are folded on a thread of their own while the window opens, with each
//! host's catch-up that arrived meanwhile, and the screens say `reading
//! the mail…` until they are in.

mod canvas;
mod drafted;
mod images;
mod key;
mod labels;
mod local;
mod start;
mod thread;
mod view;

use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dioxus_native::prelude::dioxus_vdom::ReactiveContext;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_agent_hosts::hosts::Reach;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agent_types::{ChatSeq, EndpointId, LabelName, MessageId, Revision, ThreadWork};
use rho_chat::cards::{HostRestart, ModelCause};
use rho_chat::draft::Unsent;
use rho_chat::fold::HostChat;
use rho_chat::mailbox::{Delivery, Logs, Mailbox, Said, Sent, Then};
use rho_chat::names::LabelNames;
use rho_chat::stream::MailEvent;
use rho_chat::{ThreadId, UnsentId, cards};
use rho_dealer::{Addressed as _, Claim, Marks, Snapshot};
use rho_gui_frame::{
    Address, Command, Finds, Found, FoundText, FoundThread, Frame, Label, ScreenProps, SearchPoint,
    Spelling, System, TextIndex, TextKind, TextPresenter, TextSearch, TextTarget,
};
use rho_places::Zone;

use crate::key::ThreadKey;
use crate::labels::LabelKey;

/// The mail copy being read, for [`make`]: begun as soon as the database
/// opens ([`read`]), as on a long history it is the slowest part of a
/// start.
pub struct Reading {
    mailbox: Mailbox,
    logs: futures::channel::oneshot::Receiver<Logs>,
}

/// Temporary client-side startup migration for hosts whose `EndpointId`
/// changed from pre-PQ Ed25519 to ML-DSA-65.
pub fn migrate_legacy_hosts(db: &rho_db::RhoDb, hosts: &[rho_agent_hosts::HostSpec]) {
    let attached: Vec<EndpointId> = hosts
        .iter()
        .filter_map(|spec| match &spec.target {
            rho_agent_hosts::AttachTarget::Iroh { endpoint_id, .. } => {
                Some(EndpointId(*endpoint_id.as_bytes()))
            }
            rho_agent_hosts::AttachTarget::Local { .. } => None,
        })
        .collect();
    rho_chat::cache::migrate_legacy_hosts(db, &attached);
}

/// Opens the mail copy in `db`, the window's database, and folds its logs
/// on a thread of their own, then makes every thread's claim there with
/// the `marks` the ledger sends ([`Logs::claim`]), so the desk's first
/// rank makes only what moved since.
pub fn read(db: rho_db::RhoDb, marks: std::sync::mpsc::Receiver<Arc<Snapshot>>) -> Reading {
    let (mailbox, unread) =
        Mailbox::start(db).expect("the mail copy opens: the database is the window's");
    let (folded, logs) = futures::channel::oneshot::channel();
    std::thread::Builder::new()
        .name("rho-gui mail".into())
        .spawn(move || {
            let started = std::time::Instant::now();
            let mut read = unread.read();
            tracing::info!(took = ?started.elapsed(), "the mail is folded");
            // The ledger sends its marks once it is read; one that cannot
            // open stops the window.
            if let Ok(marks) = marks.recv() {
                let started = std::time::Instant::now();
                read.claim(&marks);
                tracing::info!(took = ?started.elapsed(), "the mail is claimed");
            }
            let _ = folded.send(read);
        })
        .expect("a thread to fold the mail on");
    Reading { mailbox, logs }
}

/// Makes the chat system from the mail [`read`] began; a
/// [`rho_gui_frame::Make`] once the binary hands it that.
pub fn make(frame: Frame, Reading { mailbox, logs }: Reading) -> Rc<dyn System> {
    // The window's, as the frame's own state is: the deliveries that
    // write it run in the window's topmost scope, outliving any screen.
    let mailbox = Signal::new_in_scope(mailbox, ScopeId::ROOT);
    frame.publish(mailbox);
    frame.publish(rho_gui_frame::ModelStuck(Memo::new(move || {
        mailbox.read().stuck()
    })));
    frame.publish(thread::Writing::default());
    let rows = Rc::new(RefCell::new(Rows::default()));
    let pumped = rows.clone();
    spawn(async move {
        let Ok(logs) = logs.await else {
            return;
        };
        let mut held = mailbox;
        let (events, deliveries) = held.write().read_in(logs);
        for delivery in deliveries {
            deliver(frame, mailbox, delivery);
        }
        pump(frame, mailbox, &pumped, events).await;
    });
    spawn(tell(frame, mailbox));
    // The window's images, when it serves any: the files agents' messages
    // name are read on their hosts.
    if let Some(images) = try_consume_context::<rho_gui_content::Images>() {
        images::read_on_hosts(frame, mailbox, &images);
    }
    Rc::new(Chat {
        mailbox,
        frame,
        rows,
        locals: local::Locals::default(),
    })
}

struct Chat {
    mailbox: Signal<Mailbox>,
    frame: Frame,
    /// The rows `Places` listed last.
    rows: Rc<RefCell<Rows>>,
    locals: local::Locals,
}

/// Says what came of what the user sent, whichever system sent it: an
/// unsent thread a host took is that host's thread now, and takes its
/// place among the places.
async fn tell(frame: Frame, mut mailbox: Signal<Mailbox>) {
    let (watch, mut moved) = ReactiveContext::new();
    loop {
        if watch.reset_and_run_in(|| mailbox.read().has_said()) {
            let said = mailbox.write().take_said();
            for said in said {
                match said {
                    Said::Started {
                        unsent,
                        thread,
                        text,
                    } => {
                        // Writing on in it, the user goes on writing in
                        // the thread it became.
                        let writing = frame.in_view() == Some(unsent.address())
                            && frame.mode() == rho_gui_frame::Mode::Insert;
                        frame.replace(&unsent.address(), thread.address());
                        if writing {
                            thread::Writing::of(frame).carry(thread);
                        }
                        frame.echo(format!(
                            "started: {}",
                            view::first_line(rho_tokens::subject(&text))
                        ));
                    }
                    Said::Refused { what, reason } => {
                        frame.echo(refused_echo(&mailbox.peek(), what, &reason));
                    }
                }
            }
        }
        if moved.next().await.is_none() {
            return;
        }
    }
}

/// What the echo line says of something the host refused: a start, or a
/// reply, which names its thread last, as the user may be anywhere by
/// then (`not sent` in the thread itself): what happened comes first, so
/// a cut takes the name.
fn refused_echo(mailbox: &Mailbox, what: Sent, reason: &str) -> String {
    let reason = rho_agent_types::one_line(reason);
    match what {
        Sent::Unsent(_) => format!("not started: {reason}"),
        Sent::Reply(thread) => {
            match (mailbox.chat(thread.host)).and_then(|chat| chat.name(thread.message)) {
                Some(name) => format!("reply not sent: {reason} · {name}"),
                None => format!("reply not sent: {reason}"),
            }
        }
    }
}

pub static RENAME_THREAD: Spelling = Spelling {
    name: "rename thread",
    aliases: &[("rename", 9), ("name thread", 8), ("title thread", 6)],
    argument: Some("name"),
};

/// Says `continue` in every thread a host's restart interrupted
/// (`agents.a restart is one card`).
pub static RESUME_INTERRUPTED: Spelling = Spelling {
    name: "resume interrupted threads",
    aliases: &[("resume all", 9), ("continue all", 7), ("resume", 6)],
    argument: None,
};

/// What the user says in each thread `resume interrupted threads` resumes.
const RESUME_WORDS: &str = "continue";

pub static DISCARD_THREAD: Spelling = Spelling {
    name: "discard thread",
    aliases: &[("discard", 9), ("cancel start", 7), ("drop thread", 6)],
    argument: None,
};

/// Every command the chat system spells, for a test that ranks all systems'
/// together.
pub static SPELLINGS: &[&Spelling] = &[
    &start::NEW_LOCAL_THREAD,
    &RENAME_THREAD,
    &DISCARD_THREAD,
    &RESUME_INTERRUPTED,
    &labels::LIST_LABELS,
    &labels::CREATE_LABEL,
    &labels::RENAME_LABEL,
    &labels::REMOVE_LABEL,
    &labels::TAG_THREAD,
    &labels::UNTAG_THREAD,
    &thread::commands::QUOTE_MESSAGE,
    &thread::commands::WRITE_REPLY_AGAIN,
    &thread::commands::SEND_MESSAGE,
    &thread::commands::FORK_THREAD,
    &thread::commands::DROP_IMAGES,
];

/// What an unsent thread is called, queued or not, as a started one is
/// ([`rho_tokens::subject`]): the first line of its words after the
/// `:tokens` they start with, else what it is.
fn unsent_title(unsent: &Unsent) -> String {
    match view::first_line(rho_tokens::subject(&unsent.draft.text)) {
        line if !line.is_empty() => line,
        _ if unsent.under.is_some() => "new tangent".to_owned(),
        _ => "new thread".to_owned(),
    }
}

impl System for Chat {
    fn kinds(&self) -> &'static [&'static str] {
        &[
            ModelCause::KIND,
            HostRestart::KIND,
            ThreadId::KIND,
            canvas::CanvasId::KIND,
            UnsentId::KIND,
            Address::NOTE,
            LabelKey::KIND,
        ]
    }

    /// A label and a model's cause have no screen; nor has an unsent
    /// thread once it is gone.
    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        if let Some(canvas) = canvas::CanvasId::from_address(address) {
            let mailbox = self.mailbox.peek();
            mailbox
                .chat(canvas.thread.host)?
                .canvas(canvas.thread.message)?;
            return Some(canvas::CanvasScreen);
        }
        match ThreadKey::from_address(address)? {
            ThreadKey::Unsent(id) => self.mailbox.peek().unsent(id)?,
            _ => return Some(thread::Thread),
        };
        Some(thread::Thread)
    }

    fn css(&self) -> &'static str {
        include_str!("chat.css")
    }

    /// Reading the mail subscribes: a list that names a thread names it
    /// again once the mail is read in.
    fn title(&self, address: &Address) -> Option<String> {
        if let Some(cause) = ModelCause::from_address(address) {
            return Some(cause.title());
        }
        if canvas::CanvasId::from_address(address).is_some() {
            return Some("canvas".to_owned());
        }
        if let Some(restart) = HostRestart::from_address(address) {
            let mailbox = self.mailbox.read();
            let threads = view::interrupted(&mailbox, Some(restart.host)).len();
            return Some(HostRestart::title(
                &mailbox.host_name(restart.host),
                threads,
            ));
        }
        if let Some(label) = LabelKey::from_address(address) {
            return Some(format!(
                ":{}",
                self.mailbox.read().label_shown(label.host, &label.name)
            ));
        }
        match ThreadKey::from_address(address)? {
            ThreadKey::Remote(id) => self.mailbox.read().chat(id.host)?.name(id.message),
            ThreadKey::Unsent(id) => Some(unsent_title(self.mailbox.read().unsent(id)?)),
            ThreadKey::Local(id) => {
                let attention = self.frame.attention();
                let thread = rho_local::thread(&attention.read().marks, id);
                Some(local::title(thread.as_ref()))
            }
        }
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

    /// A host's thread carries its root's labels; a label carries itself.
    fn labels(&self, address: &Address) -> Vec<Label> {
        labels::labels_of(&self.mailbox.peek(), address)
    }

    /// A model's cause opens the thread it holds up that was written in
    /// last, and a host's restart the thread it interrupted that was; they
    /// are never places of their own.
    fn visit(&self, address: &Address) -> bool {
        if let Some(restart) = HostRestart::from_address(address) {
            let (threads, name) = {
                let mailbox = self.mailbox.peek();
                let threads = view::interrupted(&mailbox, Some(restart.host));
                (threads, mailbox.host_name(restart.host))
            };
            match threads.first() {
                Some(thread) => {
                    self.frame.open(thread.address());
                    self.frame.echo(format!(
                        "{} · resume all continues them",
                        HostRestart::title(&name, threads.len())
                    ));
                }
                None => self
                    .frame
                    .echo(format!("{name} restarted: no thread waits on it now")),
            }
            return true;
        }
        let Some(cause) = ModelCause::from_address(address) else {
            return false;
        };
        match view::held_by(&self.mailbox.peek(), &cause) {
            Some(thread) => self.frame.open(thread.address()),
            None => self
                .frame
                .echo(format!("{}: no thread waits on it now", cause.title())),
        }
        true
    }

    /// A thread lives on the host whose log holds it; an unsent one on
    /// none yet, and a `🔒` one on none ever.
    fn host(&self, address: &Address) -> Option<HostId> {
        let mailbox = self.mailbox.peek();
        let thread = match canvas::CanvasId::from_address(address) {
            Some(canvas) => canvas.thread,
            None => ThreadId::from_address(address)?,
        };
        mailbox.host_of(thread.host)
    }

    /// A thread with a canvas has it on its strip (`chat.Canvas`).
    fn attached(&self, place: &Address) -> Vec<Address> {
        let Some(thread) = ThreadId::from_address(place) else {
            return Vec::new();
        };
        let mailbox = self.mailbox.read();
        match mailbox
            .chat(thread.host)
            .and_then(|chat| chat.canvas(thread.message))
        {
            Some(_) => vec![canvas::address_of(thread)],
            None => Vec::new(),
        }
    }

    fn is_pane(&self, address: &Address) -> bool {
        canvas::CanvasId::from_address(address).is_some()
    }

    fn commands(&self, _frame: Frame) -> Vec<Command> {
        let mut commands = start::commands(self.mailbox);
        commands.extend(labels::commands(self.mailbox));
        if !view::interrupted(&self.mailbox.peek(), None).is_empty() {
            let mailbox = self.mailbox;
            commands.push(Command::new(&RESUME_INTERRUPTED, move |frame, _, _| {
                resume_interrupted(frame, mailbox)
            }));
        }
        if let Some(key) = self
            .frame
            .here()
            .and_then(|here| ThreadKey::from_address(&here))
        {
            commands.extend(thread_commands(self.mailbox, key));
        }
        commands
    }

    fn find(&self) -> Finds {
        let attention = self.frame.attention();
        let marks = &attention.peek().marks;
        find(
            &self.mailbox.peek(),
            marks,
            &self.locals,
            &mut self.rows.borrow_mut(),
        )
    }

    /// The words of every host's messages, every unsent thread's, the
    /// draft of the thread in view, and with `local:` every `🔒` entry.
    fn text_sources(&self, search: &mut TextSearch) {
        let attention = self.frame.attention();
        self.locals.text_sources(&attention.peek().marks, search);
        if !search.includes(TextKind::Chat) {
            return;
        }
        let mailbox = self.mailbox.peek();
        let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
        let mut unsent = TextIndex::default();
        for (id, held) in mailbox.unsents() {
            unsent.update(id, held.draft.text.clone(), held.at.0);
        }
        search.add(unsent, |id: UnsentId| TextTarget::Draft(id.address()));
        // Every reply half written, in any thread.
        let mut drafts = TextIndex::default();
        for (thread, draft) in mailbox.drafts() {
            drafts.update(thread.address(), draft.text.clone(), now);
        }
        for (thread, draft) in mailbox.local_drafts() {
            drafts.update(thread.address(), draft.text.clone(), now);
        }
        search.add(drafts, TextTarget::Draft);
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
    /// with the thread's subject and its labels; a draft's in its thread,
    /// and an entry's in its `🔒` thread.
    fn text_presenter(&self) -> Option<TextPresenter<'_>> {
        let mailbox = self.mailbox.peek();
        let names = mailbox.label_names();
        let aliases: HashMap<EndpointId, String> = mailbox.hosts().into_iter().collect();
        let mut threads: HashMap<ThreadId, (Address, String)> = HashMap::new();
        let mut local = self.locals.presenter();
        let frame = self.frame;
        Some(Box::new(move |hit| {
            let (host, message) = match &hit.target {
                TextTarget::Draft(address) => {
                    let thread = match ThreadKey::from_address(address)? {
                        ThreadKey::Remote(thread) => named(&mailbox, &names, &aliases, thread)?,
                        ThreadKey::Unsent(unsent) => unsent_title(mailbox.unsent(unsent)?),
                        ThreadKey::Local(thread) => {
                            let attention = frame.attention();
                            local::title(
                                rho_local::thread(&attention.peek().marks, thread).as_ref(),
                            )
                        }
                    };
                    return Some(FoundText {
                        address: address.clone(),
                        title: format!("Draft · {thread}"),
                        line: hit.line().to_owned(),
                        point: SearchPoint::Draft(hit.row),
                    });
                }
                &TextTarget::Message { host, message } => (host, message),
                TextTarget::Local(_) => {
                    let attention = frame.attention();
                    return local(hit, &attention.peek().marks);
                }
            };
            let chat = mailbox.chat(host)?;
            if !hit.is_from(chat.text(), &message) || chat.agent_only(chat.thread_of(message)) {
                return None;
            }
            let thread = ThreadId {
                host,
                message: chat.subthread_of(message),
            };
            let (owner, title) = match threads.entry(thread) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let title = format!("Message · {}", named(&mailbox, &names, &aliases, thread)?);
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

    fn claims(&self, marks: &Marks) -> Option<Vec<Arc<Claim>>> {
        let mailbox = self.mailbox.read();
        let hosts = self.frame.hosts();
        let answering = |host: HostId| {
            hosts.iter().any(|view| {
                view.id == host
                    && matches!(Reach::of(&view.status), Reach::Online | Reach::Connecting)
            })
        };
        if still_reading(&mailbox, answering) {
            return None;
        }
        let mut claims = mailbox.claims(marks);
        claims.extend(self.locals.claims(marks));
        // Every thread whose Draft holds words is a card, or presses harder
        // for them (`rho-dealer` A18). Few threads hold a draft; the claims
        // of the rest are handed out as they are.
        let changed = |address: Address, draft: &rho_chat::draft::Draft| {
            draft.holds_words().then_some(drafted::Drafted {
                address,
                changed: draft.changed,
            })
        };
        let unsent = mailbox.unsents().filter_map(|(id, unsent)| {
            let writing = unsent.state == rho_chat::draft::UnsentState::Writing;
            (writing && !unsent.is_empty())
                .then(|| changed(id.address(), &unsent.draft))
                .flatten()
        });
        let words: Vec<drafted::Drafted> = (mailbox.drafts())
            .filter_map(|(thread, draft)| changed(thread.address(), draft))
            .chain(
                (mailbox.local_drafts())
                    .filter_map(|(thread, draft)| changed(thread.address(), draft)),
            )
            .chain(unsent)
            .collect();
        drafted::deal(&mut claims, words, marks, |address| {
            Some(match ThreadKey::from_address(address)? {
                ThreadKey::Remote(thread) => drafted::Named {
                    title: mailbox.chat(thread.host)?.name(thread.message)?,
                    labels: mailbox.labels_shown(thread),
                },
                ThreadKey::Unsent(id) => drafted::Named {
                    title: unsent_title(mailbox.unsent(id)?),
                    labels: Vec::new(),
                },
                ThreadKey::Local(thread) => {
                    let thread = rho_local::thread(marks, thread);
                    drafted::Named {
                        title: local::title(thread.as_ref()),
                        labels: (thread.iter())
                            .flat_map(|thread| thread.tags.iter().map(ToString::to_string))
                            .collect(),
                    }
                }
            })
        });
        Some(claims)
    }
}

/// `rename thread` on a host's thread or a `🔒` one, and `discard thread`
/// on one not started yet.
fn thread_commands(mailbox: Signal<Mailbox>, key: ThreadKey) -> Vec<Command> {
    let rename = move |frame: Frame, name: String| match key {
        ThreadKey::Remote(thread) => {
            let call = {
                let held = mailbox.peek();
                let Some(chat) = held.chat(thread.host) else {
                    return frame.echo("rename thread: its host is not attached");
                };
                let root = ThreadId {
                    host: thread.host,
                    message: chat.thread_of(thread.message),
                };
                held.name_thread(root, name.trim().to_owned())
            };
            let Some(call) = call else {
                return frame.echo("rename thread: its host is not attached");
            };
            let answer = frame.runtime().spawn(call);
            dioxus_native::prelude::dioxus_vdom::spawn_forever(async move {
                match answer.await {
                    // The name the host took: its own fold of the rename
                    // arrives after this answer, so the mailbox still holds
                    // the old one here.
                    Ok(Ok(())) => frame.echo(match name.trim() {
                        "" => "renamed by its first line".to_owned(),
                        name => format!("renamed: {name}"),
                    }),
                    Ok(Err(error)) => frame.echo(format!(
                        "rename thread: {}",
                        rho_agent_types::one_line(&error.to_string())
                    )),
                    Err(_) => {}
                }
            });
        }
        ThreadKey::Local(thread) => {
            frame.say(vec![rho_local::rename(thread, &name)]);
            frame.echo(match name.trim() {
                "" => "renamed by its first line".to_owned(),
                name => format!("renamed: {name}"),
            });
        }
        ThreadKey::Unsent(_) => {}
    };
    let mut commands = Vec::new();
    if !matches!(key, ThreadKey::Unsent(_)) {
        commands.push(
            Command::new(&RENAME_THREAD, move |frame, _, typed| {
                if let Some(typed) = typed.filter(|typed| !typed.trim().is_empty()) {
                    return rename(frame, typed);
                }
                let now = frame.title(&key.address()).unwrap_or_default();
                frame.ask(
                    rho_gui_frame::Prompt::new(
                        "rename thread to:",
                        |_| Vec::new(),
                        move |frame, line, _| rename(frame, line),
                    )
                    .line(now),
                );
            })
            .here(),
        );
    }
    if let ThreadKey::Unsent(id) = key {
        commands.push(
            Command::new(&DISCARD_THREAD, move |frame, _, _| {
                let on_its_way = match mailbox.peek().unsent(id).map(|unsent| &unsent.state) {
                    Some(rho_chat::draft::UnsentState::Sending(host)) => Some(*host),
                    _ => None,
                };
                let mut mailbox = mailbox;
                if !mailbox.write().discard_unsent(id) {
                    let host =
                        on_its_way.map_or_else(String::new, |host| mailbox.peek().host_name(host));
                    return frame.echo(format!("discard thread: on its way to {host} already"));
                }
                // Gone, it leaves the user on the Desk, as `done` does,
                // rather than in whichever thread was open before it.
                frame.close_place(&id.address());
                frame.open(Address::new(rho_gui_frame::DESK, ""));
                frame.echo("discarded");
            })
            .here(),
        );
    }
    commands
}

/// Every thread and label `Places` lists: a host's thread with its status
/// words and its labels, an unsent thread as it is being written, a `🔒`
/// thread with its newest words, and a label with what it binds.
/// `:tide@lab` finds what shows as `:tide`. While every host's row is made
/// anew, each call makes the rows it can in [`PIECE`] and says more are
/// to come ([`Finds::Part`]).
fn find(mailbox: &Mailbox, marks: &Marks, locals: &local::Locals, rows: &mut Rows) -> Finds {
    let hosts = mailbox.hosts();
    let mut gone: Vec<Address> = Vec::new();
    if let Some(labels) = rows.anew_wanted(mailbox) {
        rows.labels = Some(labels);
        let held: HashSet<EndpointId> = hosts.iter().map(|(host, _)| *host).collect();
        rows.hosts.retain(|host, kept| {
            let stays = held.contains(host);
            if !stays {
                gone.extend(kept.all().map(|id| {
                    ThreadId {
                        host: *host,
                        message: id,
                    }
                    .address()
                }));
            }
            stays
        });
        for (host, kept) in &mut rows.hosts {
            if let Some(chat) = mailbox.chat(*host) {
                kept.anew(chat);
            }
        }
    }
    let names = mailbox.label_names();
    // The unsent threads and the labels, every time.
    let mut listed: Vec<Rc<Found>> = mailbox
        .unsents()
        .map(|(id, unsent)| Found {
            address: id.address(),
            title: unsent_title(unsent),
            description: String::new(),
            thread: Some(FoundThread {
                // Sent, it waits for its host to have it.
                status: Some(unsent.state.word().to_owned()),
                work: None,
                zone: Zone::Remote,
                unsent: true,
            }),
            recency: unsent.at.0,
            also: Vec::new(),
        })
        .chain(labels::rows(mailbox))
        .map(Rc::new)
        .collect();
    let every: HashSet<Address> = listed.iter().map(|found| found.address.clone()).collect();
    gone.extend(rows.every_time.difference(&every).cloned());
    rows.every_time = every;
    locals.find(marks, &mut listed, &mut gone);
    let until = Instant::now() + PIECE;
    let mut more = false;
    for (endpoint, alias) in &hosts {
        let Some(chat) = mailbox.chat(*endpoint) else {
            continue;
        };
        let host = cards::Host {
            endpoint: *endpoint,
            chat,
            name: alias,
            names: &names,
        };
        let kept = rows.hosts.entry(*endpoint).or_insert_with(|| {
            let mut new = HostRows::default();
            new.anew(chat);
            new
        });
        more |= kept.make(&host, until, &mut listed, &mut gone);
    }
    if more {
        let new = rows.hosts.values().map(HostRows::new).sum();
        return Finds::Part { listed, gone, new };
    }
    for (endpoint, alias) in &hosts {
        if let Some(chat) = mailbox.chat(*endpoint)
            && let Some(kept) = rows.hosts.get_mut(endpoint)
        {
            let host = cards::Host {
                endpoint: *endpoint,
                chat,
                name: alias,
                names: &names,
            };
            kept.moved(&host, &mut listed, &mut gone);
        }
    }
    Finds::Moved { listed, gone }
}

/// How long one call makes rows for while every row is made anew, give or
/// take one row: a fraction of the frame's slice ([`Frame::places_moved`]),
/// whose listing folds them a piece at a time too, so the frame takes them
/// in while the window is idle and no key waits on them. A row takes from a
/// few microseconds to far more for a long thread, so the rows are timed,
/// not counted.
const PIECE: Duration = Duration::from_micros(100);

/// The row of `thread` on `host`, if `Places` lists it: a root the user
/// reads, with its status words and its labels, or its host's name when
/// it has none.
fn row(host: &cards::Host<'_>, thread: MessageId) -> Option<Found> {
    let chat = host.chat;
    let mail = chat.message(thread)?;
    if mail.revision == Revision::Deleted || !chat.is_thread(thread) || chat.agent_only(thread) {
        return None;
    }
    let (words, latest) = chat.thread_activity(thread);
    let labels = context(host, thread);
    // `:tide@lab` finds a thread whose label shows as `:tide`.
    let also = chat
        .labels_of(thread)
        .iter()
        .map(|label| format!(":{}", rho_chat::names::qualified(label.as_str(), host.name)))
        .filter(|qualified| {
            labels
                .as_deref()
                .is_none_or(|labels| !labels.split(' ').any(|shown| shown == qualified))
        })
        .collect();
    Some(Found {
        address: ThreadId {
            host: host.endpoint,
            message: thread,
        }
        .address(),
        title: chat.name(thread)?,
        description: labels.unwrap_or_else(|| host.name.to_owned()),
        thread: Some(FoundThread {
            status: words,
            work: chat.work(thread),
            zone: Zone::Remote,
            unsent: false,
        }),
        recency: latest.map_or(0, |at| at.0),
        also,
    })
}

/// A thread as a found row names it after what it is: its subject and
/// its labels, `Flaky clock test · :tide@lab`.
fn named(
    mailbox: &Mailbox,
    names: &LabelNames,
    aliases: &HashMap<EndpointId, String>,
    thread: ThreadId,
) -> Option<String> {
    let chat = mailbox.chat(thread.host)?;
    let subject = chat.name(chat.thread_of(thread.message))?;
    let host = cards::Host {
        endpoint: thread.host,
        chat,
        name: aliases.get(&thread.host)?,
        names,
    };
    Some(match context(&host, thread.message) {
        Some(labels) => format!("{subject} · {labels}"),
        None => subject,
    })
}

/// The labels of the thread `message` is in, `:tide :flaky`, if it has
/// any.
fn context(host: &cards::Host<'_>, message: MessageId) -> Option<String> {
    let labels = cards::labels(host, host.chat.thread_of(message));
    (!labels.is_empty()).then(|| {
        labels
            .iter()
            .map(|label| format!(":{label}"))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

/// Every label as the window shows it: what every row's labels are said
/// in.
type ShownLabels = Vec<(EndpointId, LabelName, String)>;

/// Every thread's row as `Places` last took it. Making a row walks the
/// thread's messages for its status, thousands in a long one, for every
/// thread on every `space f`; so a listing makes again only the rows of
/// threads something moved under since ([`HostChat::touched_since`]: a
/// message, a name, a move, a label) and of those whose work moved, which
/// the host says whole ([`HostChat::works`]). Every row is made again when
/// the labels are shown otherwise, or a host's log is read again from the
/// start; tens of thousands of rows take tens of milliseconds, so they are
/// made a piece at a time.
#[derive(Default)]
pub(crate) struct Rows {
    /// The labels the rows were said with; none before the first listing.
    labels: Option<ShownLabels>,
    hosts: HashMap<EndpointId, HostRows>,
    /// The unsent threads and labels, which are listed every time.
    every_time: HashSet<Address>,
}

impl Rows {
    /// The labels every row is to be made anew with, when the rows were
    /// said with others or a host's log was read again from the start.
    fn anew_wanted(&self, mailbox: &Mailbox) -> Option<ShownLabels> {
        let reread = mailbox.hosts().iter().any(|(host, _)| {
            mailbox
                .chat(*host)
                .zip(self.hosts.get(host))
                .is_some_and(|(chat, kept)| chat.head < kept.head)
        });
        let labels = mailbox.labels();
        (reread || self.labels.as_ref() != Some(&labels)).then_some(labels)
    }
}

/// One host's rows, as of a point in its log.
#[derive(Default)]
struct HostRows {
    /// The newest record the rows were made from.
    head: ChatSeq,
    work: BTreeMap<MessageId, ThreadWork>,
    /// The threads listed.
    listed: HashSet<MessageId>,
    /// While every row is made anew: what is left to make.
    anew: Option<Anew>,
}

/// What is left of making every row of a host anew.
struct Anew {
    /// The threads there were when it began, not made yet.
    todo: Vec<MessageId>,
    /// The threads listed before it began and not listed again yet, which
    /// go once every row is made.
    was: HashSet<MessageId>,
}

impl HostRows {
    /// Begins making every thread's row anew, as of the newest record:
    /// what moves meanwhile is made again after ([`Self::moved`]).
    fn anew(&mut self, chat: &HostChat) {
        let mut todo: Vec<MessageId> = chat.roots().to_vec();
        // Made from the end: the first roots first.
        todo.reverse();
        let mut was = std::mem::take(&mut self.listed);
        if let Some(begun) = self.anew.take() {
            was.extend(begun.was);
        }
        self.anew = Some(Anew { todo, was });
        self.head = chat.head;
        self.work = chat.works().collect();
    }

    /// About how many threads left to make anew were not listed before.
    fn new(&self) -> usize {
        self.anew
            .as_ref()
            .map_or(0, |anew| anew.todo.len().saturating_sub(anew.was.len()))
    }

    /// Every thread listed, or listed before what is made anew.
    fn all(&self) -> impl Iterator<Item = MessageId> + '_ {
        self.listed
            .iter()
            .chain(self.anew.iter().flat_map(|anew| &anew.was))
            .copied()
    }

    /// Makes rows left to make anew until `until`, at least one, and says
    /// whether some are still left; once none are, the threads not listed
    /// again go.
    fn make(
        &mut self,
        host: &cards::Host<'_>,
        until: Instant,
        listed: &mut Vec<Rc<Found>>,
        gone: &mut Vec<Address>,
    ) -> bool {
        let Some(anew) = &mut self.anew else {
            return false;
        };
        while let Some(id) = anew.todo.pop() {
            if let Some(found) = row(host, id) {
                anew.was.remove(&id);
                self.listed.insert(id);
                listed.push(Rc::new(found));
            }
            if Instant::now() >= until {
                break;
            }
        }
        if !anew.todo.is_empty() {
            return true;
        }
        let anew = self.anew.take().expect("being made anew");
        let endpoint = host.endpoint;
        gone.extend(anew.was.into_iter().map(|message| {
            ThreadId {
                host: endpoint,
                message,
            }
            .address()
        }));
        false
    }

    /// Makes again the rows that moved since, and says which threads are
    /// no longer listed.
    fn moved(
        &mut self,
        host: &cards::Host<'_>,
        listed: &mut Vec<Rc<Found>>,
        gone: &mut Vec<Address>,
    ) {
        let chat = host.chat;
        let mut again: BTreeSet<MessageId> = chat
            .touched_since(self.head)
            .map(|id| chat.thread_of(id))
            .collect();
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
        // A thread moved under another is listed no longer.
        again.extend(chat.touched_since(self.head));
        for id in again {
            match row(host, id) {
                Some(found) => {
                    self.listed.insert(id);
                    listed.push(Rc::new(found));
                }
                None => {
                    if self.listed.remove(&id) {
                        gone.push(
                            ThreadId {
                                host: host.endpoint,
                                message: id,
                            }
                            .address(),
                        );
                    }
                }
            }
        }
        self.head = chat.head;
    }
}

/// Hands every host's session events to the mailbox, and sends what they
/// free. Once the mail is in, and whenever what it heard means every row
/// `Places` lists is to be made anew, the frame is told to take the rows
/// in while the window is idle, so no key waits on them.
async fn pump(
    frame: Frame,
    mut mailbox: Signal<Mailbox>,
    rows: &RefCell<Rows>,
    mut events: futures::channel::mpsc::UnboundedReceiver<MailEvent>,
) {
    frame.places_moved();
    while let Some(event) = events.next().await {
        thread::Writing::of(frame).write_back(mailbox);
        let (delivery, migrated) = {
            let mut held = mailbox.write();
            let delivery = held.heard(event);
            let migrated = held.take_migrated_hosts();
            (delivery, migrated)
        };
        if !migrated.is_empty() {
            frame.attention().write().reload_marks();
            frame.places_moved();
        }
        if let Some(delivery) = delivery {
            deliver(frame, mailbox, delivery);
        }
        let held = mailbox.peek();
        if rows.borrow().anew_wanted(&held).is_some() {
            frame.places_moved();
        }
    }
}

/// Waits for a post's answer and hands it back, then sends the next, or
/// the same again a while after its host was not reached. The wait is the
/// window's, not the screen's that sent it: a screen that goes, as an
/// unsent thread's does once its host has it, must not take the answer
/// with it, or the host's outbox waits on it for good.
/// Says `continue` in every thread a host's restart interrupted, as the
/// user would in each: it wakes their agents, and leaves each draft as it
/// is. Their card goes as their agents work again.
fn resume_interrupted(frame: Frame, mut mailbox: Signal<Mailbox>) {
    let threads = view::interrupted(&mailbox.peek(), None);
    let mut deliveries = Vec::new();
    for thread in &threads {
        deliveries.extend(mailbox.write().reply(
            *thread,
            Vec::new(),
            RESUME_WORDS.to_owned(),
            None,
            rho_chat::mailbox::Written::Command,
        ));
    }
    for delivery in deliveries {
        deliver(frame, mailbox, delivery);
    }
    frame.echo(match threads.len() {
        0 => "nothing to resume".to_owned(),
        1 => "resumed 1 interrupted thread".to_owned(),
        n => format!("resumed {n} interrupted threads"),
    });
}

pub(crate) fn deliver(frame: Frame, mut mailbox: Signal<Mailbox>, delivery: Delivery) {
    dioxus_native::prelude::dioxus_vdom::spawn_forever(async move {
        let Delivery { endpoint, answer } = delivery;
        let answer = answer.await;
        thread::Writing::of(frame).write_back(mailbox);
        let then = mailbox.write().delivered(endpoint, answer);
        let next = match then {
            Then::Deliver(next) => Some(next),
            Then::Retry(endpoint) => {
                // Made on the runtime, inside the task: a tokio timer needs
                // a runtime as it is made, and the window's thread has none.
                let wait = frame
                    .runtime()
                    .spawn(async { tokio::time::sleep(rho_chat::mailbox::RETRY_AFTER).await });
                let _ = wait.await;
                mailbox.write().redeliver(endpoint)
            }
            Then::Wait => None,
        };
        if let Some(next) = next {
            deliver(frame, mailbox, next);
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

/// Whether the Desk still says `reading…` rather than count: until the
/// copy is read, and on a first start, while the copy holds no host's mail
/// yet, until each host `answering` names has answered (`0 wait` would be
/// false meanwhile). Once the copy holds any host's mail the Desk counts
/// from it, and a host still connecting adds its cards when it answers.
fn still_reading(mailbox: &Mailbox, answering: impl Fn(HostId) -> bool) -> bool {
    !mailbox.is_read()
        || (!mailbox.holds_mail() && mailbox.unknown_hosts().into_iter().any(answering))
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{
        Address as From, AgentIdDomain, ChatEvent, ChatRecord, ContentPart, LabelBinding,
        RuntimeCatalogue, UnixMs, Voice,
    };
    use rho_chat::LocalThreadId;
    use rho_chat::draft::Draft;
    use rho_chat::names::LabelNames;

    use super::*;
    use crate::start::{Plan, Sending, Where};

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

    fn label(name: &str) -> LabelName {
        LabelName::parse(name).unwrap()
    }

    fn labelled(seq: u64, name: &str, binding: LabelBinding) -> ChatRecord {
        record(
            seq,
            ChatEvent::Label {
                name: label(name),
                binding: Some(binding),
            },
        )
    }

    fn tagged(seq: u64, thread: u64, names: &[&str]) -> ChatRecord {
        record(
            seq,
            ChatEvent::Tagged {
                thread: id(thread),
                labels: names.iter().map(|name| label(name)).collect(),
            },
        )
    }

    const HOST: EndpointId = EndpointId([7; 32]);

    /// Makes every row anew at once.
    fn every(kept: &mut HostRows, chat: &HostChat, listed: &mut Vec<Rc<Found>>) {
        let names = LabelNames::new([(HOST, chat)]);
        let host = cards::Host {
            endpoint: HOST,
            chat,
            name: "lab",
            names: &names,
        };
        kept.anew(chat);
        let mut gone = Vec::new();
        let until = Instant::now() + Duration::from_secs(3600);
        assert!(!kept.make(&host, until, listed, &mut gone));
        assert!(gone.is_empty(), "nothing was listed before");
    }

    fn fresh(chat: &HostChat) -> BTreeMap<Address, Found> {
        let mut listed = Vec::new();
        every(&mut HostRows::default(), chat, &mut listed);
        listed
            .into_iter()
            .map(|found| (found.address.clone(), (*found).clone()))
            .collect()
    }

    fn moved(kept: &mut HostRows, chat: &HostChat) -> (Vec<Rc<Found>>, Vec<Address>) {
        let names = LabelNames::new([(HOST, chat)]);
        let host = cards::Host {
            endpoint: HOST,
            chat,
            name: "lab",
            names: &names,
        };
        let (mut listed, mut gone) = (Vec::new(), Vec::new());
        kept.moved(&host, &mut listed, &mut gone);
        (listed, gone)
    }

    /// Lists through each step what a listing made anew lists: rows made
    /// again only where something moved, gone where a thread is no longer
    /// listed. Each step stands for a way a row moves.
    #[test]
    fn the_rows_that_moved_list_what_every_row_lists() {
        let mut chat = HostChat::default();
        chat.tell(&labelled(1, "tide", LabelBinding::Dir("~/src/tide".into())));
        chat.tell(&posted(2, None, From::User, "clock drift"));
        chat.tell(&tagged(3, 2, &["tide"]));
        chat.tell(&posted(4, None, From::User, "lint the docs"));
        chat.tell(&posted(5, Some(2), From::User, "first word"));
        let mut kept = HostRows::default();
        let mut listed = Vec::new();
        every(&mut kept, &chat, &mut listed);
        let mut listing: BTreeMap<Address, Found> = listed
            .into_iter()
            .map(|found| (found.address.clone(), (*found).clone()))
            .collect();
        assert_eq!(
            listing
                .values()
                .map(|found| (found.title.as_str(), found.description.as_str()))
                .collect::<Vec<_>>(),
            [("clock drift", ":tide"), ("lint the docs", "lab")],
        );
        let mut step = |chat: &HostChat, what: &str| {
            let (listed, gone) = moved(&mut kept, chat);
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
            assert_eq!(listing, fresh(chat), "{what}");
            made
        };
        assert!(step(&chat, "nothing moved").is_empty());
        chat.tell(&posted(6, Some(2), From::User, "second word"));
        assert_eq!(step(&chat, "a message"), ["clock drift"]);
        chat.tell(&posted(7, Some(5), From::User, "deep down"));
        assert_eq!(step(&chat, "a reply under a message"), ["clock drift"]);
        chat.tell(&record(
            8,
            ChatEvent::Named {
                thread: id(4),
                name: "Lint the docs again".into(),
            },
        ));
        assert_eq!(step(&chat, "a name"), ["Lint the docs again"]);
        chat.set_work(vec![(id(4), ThreadWork::Working)]);
        assert_eq!(step(&chat, "work starts"), ["Lint the docs again"]);
        chat.set_work(Vec::new());
        assert_eq!(step(&chat, "work ends"), ["Lint the docs again"]);
        chat.tell(&tagged(9, 4, &["tide"]));
        assert_eq!(step(&chat, "a tag"), ["Lint the docs again"]);
        chat.tell(&record(
            10,
            ChatEvent::Reparented {
                message: id(4),
                parent: Some(id(2)),
            },
        ));
        step(&chat, "a thread moved under another goes");
        chat.tell(&record(
            11,
            ChatEvent::Reparented {
                message: id(4),
                parent: None,
            },
        ));
        step(&chat, "and comes back");
        chat.tell(&record(12, ChatEvent::Deleted { message: id(2) }));
        step(&chat, "a deleted thread goes");
    }

    /// A thread whose agent cannot reach its model says `stuck` on its
    /// `Places` row rather than its latest words, and one held up by an
    /// empty allowance says so; the host posts no stop mail for either.
    #[test]
    fn a_thread_held_up_outside_its_work_says_why_on_its_row() {
        let agent = rho_agent_types::AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let mut chat = HostChat::default();
        chat.tell(&posted(1, None, From::User, "clock drift"));
        chat.tell(&posted(
            2,
            Some(1),
            From::Agent(agent),
            "Rerunning the clock test.",
        ));
        let status = |chat: &HostChat| {
            let names = LabelNames::new([(HOST, chat)]);
            let host = cards::Host {
                endpoint: HOST,
                chat,
                name: "lab",
                names: &names,
            };
            row(&host, id(1))
                .and_then(|found| found.thread)
                .expect("a thread row")
        };
        assert_eq!(
            status(&chat).status.as_deref(),
            Some("Rerunning the clock test.")
        );
        let stuck = ThreadWork::Stuck {
            provider: "gpt".into(),
            trouble: rho_agent_types::ModelTrouble::Unreachable,
            since: UnixMs(1),
        };
        chat.set_work(vec![(id(1), stuck.clone())]);
        let thread = |status: &str, work| FoundThread {
            status: Some(status.into()),
            work: Some(work),
            zone: Zone::Remote,
            unsent: false,
        };
        assert_eq!(status(&chat), thread("stuck", stuck));
        let empty = ThreadWork::AllowanceEmpty {
            account: "work".into(),
            since: UnixMs(4),
        };
        chat.set_work(vec![(id(1), empty.clone())]);
        assert_eq!(status(&chat), thread("allowance empty", empty));
    }

    /// Rows made anew a piece at a time end where making every row at once
    /// does, whatever moves between the pieces: a thread deleted before the
    /// pieces began, one deleted once made, one deleted before it was
    /// made, one renamed once made, and one posted meanwhile.
    #[test]
    fn rows_made_anew_in_pieces_list_what_every_row_lists() {
        let mut chat = HostChat::default();
        for seq in 1..41 {
            chat.tell(&posted(
                seq,
                None,
                From::User,
                &format!("tide thread {seq}"),
            ));
        }
        let mut kept = HostRows::default();
        let mut listed = Vec::new();
        every(&mut kept, &chat, &mut listed);
        let mut listing: BTreeMap<Address, Found> = listed
            .into_iter()
            .map(|found| (found.address.clone(), (*found).clone()))
            .collect();
        let address = |seq| {
            ThreadId {
                host: HOST,
                message: id(seq),
            }
            .address()
        };
        let take =
            |listing: &mut BTreeMap<Address, Found>, listed: Vec<Rc<Found>>, gone: Vec<Address>| {
                for address in gone {
                    assert!(listing.remove(&address).is_some(), "{address} was listed");
                }
                for found in listed {
                    listing.insert(found.address.clone(), (*found).clone());
                }
            };
        chat.tell(&record(41, ChatEvent::Deleted { message: id(30) }));
        kept.anew(&chat);
        let mut pieces = 0;
        loop {
            let names = LabelNames::new([(HOST, &chat)]);
            let host = cards::Host {
                endpoint: HOST,
                chat: &chat,
                name: "lab",
                names: &names,
            };
            let (mut listed, mut gone) = (Vec::new(), Vec::new());
            // Past its time at once: one row a piece.
            let more = kept.make(&host, Instant::now(), &mut listed, &mut gone);
            assert!(listed.len() <= 1);
            take(&mut listing, listed, gone);
            pieces += 1;
            if !more {
                break;
            }
            if pieces == 2 {
                // 1 and 2 are made, 40 is not yet.
                chat.tell(&record(42, ChatEvent::Deleted { message: id(1) }));
                chat.tell(&record(43, ChatEvent::Deleted { message: id(40) }));
                chat.tell(&record(
                    44,
                    ChatEvent::Named {
                        thread: id(2),
                        name: "Tide thread renamed".into(),
                    },
                ));
                chat.tell(&posted(45, None, From::User, "posted meanwhile"));
            }
        }
        assert!(pieces > 2, "{pieces} pieces");
        let (listed, gone) = moved(&mut kept, &chat);
        take(&mut listing, listed, gone);
        let fresh = fresh(&chat);
        assert!(fresh.contains_key(&address(45)) && !fresh.contains_key(&address(40)));
        assert_eq!(listing, fresh);
    }

    /// A mailbox with one host, `lab`, whose log holds `records`.
    fn mailbox(records: Vec<ChatRecord>) -> (tempfile::TempDir, Mailbox) {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        mailbox.streams(HostId(0), "lab", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(0),
            endpoint: HOST,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        mailbox.heard(MailEvent::Records {
            host: HostId(0),
            records,
        });
        (dir, mailbox)
    }

    /// On a first start the Desk reads while a host that answers has not
    /// yet; once the copy holds any host's mail it counts from that, though
    /// another host the copy holds nothing of still connects (the
    /// `iroh via security key` host that took 30 s to give up on each
    /// reconnect, blanking the Desk throughout).
    #[test]
    fn a_warm_copy_counts_while_an_empty_host_connects() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut cold, _events) = Mailbox::open(db).unwrap();
        cold.streams(HostId(1), "kelp", None, &Link::detached());
        assert!(cold.is_read());
        assert!(
            still_reading(&cold, |_| true),
            "kelp connects on a first start"
        );
        assert!(!still_reading(&cold, |_| false), "kelp is away");
        let (_dir, mut warm) = mailbox(vec![posted(2, None, From::User, "clock drift")]);
        warm.streams(HostId(1), "kelp", None, &Link::detached());
        assert_eq!(warm.unknown_hosts(), [HostId(1)]);
        assert!(
            !still_reading(&warm, |host| host == HostId(1)),
            "lab's mail counts while kelp connects"
        );
    }

    /// `new thread` opens blank from anywhere, remembering the host's
    /// thread it was opened from (a reply's root's too) and nothing from a
    /// `🔒` thread, not even the thread it came from.
    #[test]
    fn a_new_thread_opens_blank_from_anywhere() {
        let (_dir, mailbox) = mailbox(vec![
            labelled(1, "tide", LabelBinding::Repo("github.com/acme/tide".into())),
            posted(2, None, From::User, "clock drift"),
            tagged(3, 2, &["tide"]),
            posted(4, Some(2), From::User, "deep in it"),
        ]);
        for message in [2, 4] {
            let from = ThreadId {
                host: HOST,
                message: id(message),
            };
            let unsent = start::opened_from(&mailbox, Some(ThreadKey::Remote(from)));
            assert_eq!(unsent.draft, Draft::default(), "nothing carried");
            assert_eq!((unsent.origin, unsent.under), (Some(from), None));
            assert!(unsent.is_empty());
        }
        let sealed = LocalThreadId(uuid::Uuid::from_u128(9));
        let unsent = start::opened_from(&mailbox, Some(ThreadKey::Local(sealed)));
        assert_eq!(
            (unsent.draft.text.as_str(), unsent.origin, unsent.under),
            ("", None, None)
        );
    }

    /// From a thread working in `:tide`, while another attached host has
    /// a `tide` too, the new thread's bare `:` offers `tide@lab` first, as
    /// the window shows it, and the Draft holds only the `:`; picked, it
    /// starts on lab. From a thread with only a swarm or a plain tag, or
    /// from a `🔒` thread, a bare `:` offers nothing.
    #[test]
    fn a_new_thread_offers_the_workspace_it_was_opened_from_first() {
        let agent = rho_agent_types::AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let (_dir, mut mailbox) = mailbox(vec![
            labelled(1, "tide", LabelBinding::Repo("github.com/acme/tide".into())),
            labelled(2, "roboman", LabelBinding::Swarm(agent)),
            labelled(3, "flaky", LabelBinding::Tag),
            labelled(4, "alpha", LabelBinding::Dir("~/alpha".into())),
            posted(5, None, From::User, "clock drift"),
            tagged(6, 5, &["flaky", "tide"]),
            posted(7, None, From::User, "swarm work"),
            tagged(8, 7, &["roboman", "flaky"]),
        ]);
        const BOX: EndpointId = EndpointId([9; 32]);
        mailbox.streams(HostId(1), "gpu-box", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(1),
            endpoint: BOX,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        mailbox.heard(MailEvent::Records {
            host: HostId(1),
            records: vec![labelled(
                1,
                "tide",
                LabelBinding::Repo("github.com/other/tide".into()),
            )],
        });
        let mut open = |from: Option<ThreadKey>| {
            let unsent = start::opened_from(&mailbox, from);
            let id = mailbox.new_unsent(unsent);
            start::catalog(&mailbox, ThreadKey::Unsent(id), Where::Draft).unwrap()
        };
        let remote = |message| {
            Some(ThreadKey::Remote(ThreadId {
                host: HOST,
                message: id(message),
            }))
        };
        let catalog = open(remote(5));
        let offered = rho_tokens::completion(":", 1, &[], &catalog).unwrap();
        assert_eq!(offered.candidates[0], "tide@lab");
        assert_eq!(offered.ghost(":"), Some("tide@lab"));
        // `alpha` sorts first, but the workspace comes first.
        let words = rho_tokens::completion("fix :", 5, &[], &catalog).unwrap();
        assert_eq!(words.candidates[0], "tide@lab");
        let opening = rho_tokens::opening(":tide@lab fix it", &[], &catalog);
        assert_eq!(
            rho_tokens::resolve_host(&opening, &catalog).map(|resolved| resolved.host),
            Ok(HOST)
        );
        let sealed = Some(ThreadKey::Local(LocalThreadId(uuid::Uuid::from_u128(9))));
        for from in [remote(7), sealed, None] {
            let catalog = open(from);
            assert_eq!(catalog.origin_workspace, None, "{from:?}");
            assert_eq!(rho_tokens::completion(":", 1, &[], &catalog), None);
        }
    }

    /// `tag thread` keeps a host's thread to one workspace: a second label
    /// that binds a repository or a directory does not go on it, a plain
    /// tag or a swarm's does, and the one it works in may be named again.
    /// A `🔒` thread takes no host's workspace or swarm, only plain tags.
    #[test]
    fn tagging_keeps_one_workspace_and_seals_plain_tags() {
        let agent = rho_agent_types::AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let (_dir, mailbox) = mailbox(vec![
            labelled(1, "tide", LabelBinding::Repo("github.com/acme/tide".into())),
            labelled(2, "docs", LabelBinding::Dir("~/docs".into())),
            labelled(3, "roboman", LabelBinding::Swarm(agent)),
            labelled(4, "flaky", LabelBinding::Tag),
        ]);
        let on_tide = [label("tide"), label("flaky")];
        let tag = |labels: &[LabelName], name: &str| {
            labels::second_workspace(&mailbox, HOST, labels, &label(name))
        };
        assert_eq!(
            tag(&on_tide, "docs").as_deref(),
            Some("one workspace per thread · this one works in :tide")
        );
        assert_eq!(tag(&on_tide, "tide"), None);
        assert_eq!(tag(&on_tide, "flaky"), None);
        assert_eq!(tag(&on_tide, "urgent"), None, "a new plain tag");
        assert_eq!(tag(&[label("flaky")], "docs"), None, "no workspace yet");
        let sealed = |name: &str| labels::host_bound(&mailbox, &label(name));
        assert_eq!(
            sealed("tide").as_deref(),
            Some(":tide is a host's workspace · a 🔒 thread takes plain tags")
        );
        assert_eq!(
            sealed("roboman").as_deref(),
            Some(":roboman is a host's swarm · a 🔒 thread takes plain tags")
        );
        assert_eq!(sealed("flaky"), None);
        assert_eq!(sealed("ideas"), None);
    }

    /// An unsent thread, written or queued, is called by its words after
    /// the `:tokens` they start with, as a started one is; tokens alone
    /// call it what it is.
    #[test]
    fn an_unsent_thread_is_called_by_its_words_not_its_tokens() {
        let title = |text: &str| {
            let mut unsent = Unsent::new(None, None);
            unsent.draft.text = text.into();
            unsent_title(&unsent)
        };
        assert_eq!(title(":tide "), "new thread");
        assert_eq!(title(":tide :rho "), "new thread");
        assert_eq!(title(":rho :repo git@x:o/t.git "), "new thread");
        assert_eq!(title(":tide :rho fix the clock\nmore"), "fix the clock");
        assert_eq!(title(":rho :p"), ":p");
        assert_eq!(title("why :rho fails"), "why :rho fails");
        let tangent = Unsent::new(
            None,
            Some(ThreadId {
                host: HOST,
                message: id(1),
            }),
        );
        assert_eq!(unsent_title(&tangent), "new tangent");
    }

    /// Nothing about a `🔒` thread's Draft is a way to a host: it has no
    /// catalog for its tokens and no way to be sent but into its sealed
    /// entries, and keeping it leaves the outbox and the unsent threads as
    /// they were.
    #[test]
    fn a_local_draft_never_reaches_a_host() {
        let (_dir, mut mailbox) = mailbox(vec![posted(1, None, From::User, "clock drift")]);
        let sealed = ThreadKey::Local(LocalThreadId(uuid::Uuid::from_u128(9)));
        let ThreadKey::Local(thread) = sealed else {
            unreachable!()
        };
        mailbox.set_local_draft(
            thread,
            Draft {
                text: ":tide :repo github.com/acme/tide fix it".into(),
                ..Draft::default()
            },
        );
        assert_eq!(start::catalog(&mailbox, sealed, Where::Draft), None);
        assert_eq!(Sending::of(&mailbox, sealed, Where::Draft), None);
        assert_eq!(mailbox.unsents().count(), 0);
        let remote = ThreadId {
            host: HOST,
            message: id(1),
        };
        assert!(mailbox.local_in(remote).is_empty());
        assert_eq!(
            mailbox.local_draft(thread).text,
            ":tide :repo github.com/acme/tide fix it"
        );
        // What is kept of it as it closes is its own entry, nothing else.
        let marks = Marks::default();
        let writes = thread::closed(&mut mailbox, &marks, sealed);
        assert_eq!(writes.len(), 1);
        assert!(
            matches!(&writes[0], rho_ledger::attention::Write::Note { .. }),
            "{writes:?}"
        );
        assert!(mailbox.local_draft(thread).is_empty());
        assert!(thread::closed(&mut mailbox, &marks, sealed).is_empty());
    }

    /// Closed, an unsent thread holding only what it was opened with goes;
    /// one written in stays, among the places too.
    #[test]
    fn an_empty_unsent_thread_goes_as_it_closes() {
        let (_dir, mut mailbox) = mailbox(vec![
            labelled(1, "tide", LabelBinding::Dir("~/src/tide".into())),
            posted(2, None, From::User, "clock drift"),
            tagged(3, 2, &["tide"]),
        ]);
        let from = ThreadKey::Remote(ThreadId {
            host: HOST,
            message: id(2),
        });
        let empty = mailbox.new_unsent(start::opened_from(&mailbox, Some(from)));
        let written = mailbox.new_unsent(start::opened_from(&mailbox, Some(from)));
        mailbox.set_unsent_draft(
            written,
            Draft {
                text: ":tide fix the clock".into(),
                ..Draft::default()
            },
        );
        let marks = Marks::default();
        for unsent in [empty, written] {
            assert!(thread::closed(&mut mailbox, &marks, ThreadKey::Unsent(unsent)).is_empty());
        }
        assert!(mailbox.unsent(empty).is_none());
        assert!(mailbox.unsent(written).is_some());
        let mut rows = Rows::default();
        let Finds::Moved { listed, .. } =
            find(&mailbox, &marks, &local::Locals::default(), &mut rows)
        else {
            panic!("the rows are made at once");
        };
        let unsent: Vec<_> = listed
            .iter()
            .filter(|found| found.thread.as_ref().is_some_and(|thread| thread.unsent))
            .map(|found| (found.address.clone(), found.title.as_str()))
            .collect();
        assert_eq!(unsent, [(written.address(), "fix the clock")]);
    }

    /// A fresh thread's first send holds on tokens nothing knows, once:
    /// sent again they are words. A reply never holds on them.
    #[test]
    fn an_unknown_token_holds_a_start_once() {
        let (_dir, mut mailbox) = mailbox(vec![
            labelled(1, "rho", LabelBinding::Dir("~/src/rho".into())),
            posted(2, None, From::User, "clock drift"),
        ]);
        let unsent = mailbox.new_unsent(Unsent::new(None, None));
        let key = ThreadKey::Unsent(unsent);
        let catalog = start::catalog(&mailbox, key, Where::Draft).unwrap();
        let sending = Sending::of(&mailbox, key, Where::Draft).unwrap();
        assert_eq!(sending, Sending::Start);
        let text = ":rhoo fix it";
        assert_eq!(
            start::plan(sending, text, &[], &catalog, false),
            Plan::Unknown("unknown :rhoo · enter again sends as words".into())
        );
        assert_eq!(
            start::plan(sending, text, &[], &catalog, true),
            Plan::Start {
                host: HOST,
                labels: Vec::new(),
                directives: Default::default(),
            }
        );
        // Known, it goes at once and carries the label.
        assert_eq!(
            start::plan(sending, ":rho fix it", &[], &catalog, false),
            Plan::Start {
                host: HOST,
                labels: vec![label("rho")],
                directives: Default::default(),
            }
        );
        // Pasted, it is no token at all.
        assert_eq!(
            start::plan(sending, text, &[0..5], &catalog, false),
            Plan::Start {
                host: HOST,
                labels: Vec::new(),
                directives: Default::default(),
            }
        );
        let reply = ThreadKey::Remote(ThreadId {
            host: HOST,
            message: id(2),
        });
        let catalog = start::catalog(&mailbox, reply, Where::Draft).unwrap();
        assert_eq!(
            start::plan(Sending::Reply, text, &[], &catalog, false),
            Plan::Reply { labels: Vec::new() }
        );
    }

    /// A reply tags its thread with the plain tags it names and nothing
    /// else: a workspace or swarm label in it is a word, which nothing
    /// highlights as acting. A retry still takes a workspace label.
    #[test]
    fn a_reply_tags_only_with_plain_tags() {
        let swarm = rho_agent_types::AgentId::from_counter(1, &AgentIdDomain(1)).unwrap();
        let (_dir, mailbox) = mailbox(vec![
            labelled(1, "rho", LabelBinding::Dir("~/src/rho".into())),
            labelled(2, "roboman", LabelBinding::Swarm(swarm)),
            labelled(3, "urgent", LabelBinding::Tag),
            posted(4, None, From::User, "clock drift"),
            posted(5, None, From::User, "fix the clock"),
            posted(6, Some(5), From::StartFailed, "no such repo"),
        ]);
        let reply = ThreadKey::Remote(ThreadId {
            host: HOST,
            message: id(4),
        });
        let catalog = start::catalog(&mailbox, reply, Where::Draft).unwrap();
        let text = ":rho :roboman :urgent look again";
        assert_eq!(
            start::plan(Sending::Reply, text, &[], &catalog, false),
            Plan::Reply {
                labels: vec![label("urgent")]
            }
        );
        let classes: Vec<_> = rho_tokens::classify(&rho_tokens::scan(text, &[]), &catalog)
            .into_iter()
            .map(|(_, class)| class)
            .collect();
        assert_eq!(
            classes,
            [
                rho_tokens::Class::Unknown,
                rho_tokens::Class::Unknown,
                rho_tokens::Class::Known
            ]
        );
        let retry = ThreadKey::Remote(ThreadId {
            host: HOST,
            message: id(5),
        });
        let sending = Sending::of(&mailbox, retry, Where::Opening).unwrap();
        let catalog = start::catalog(&mailbox, retry, Where::Opening).unwrap();
        assert_eq!(
            start::plan(sending, ":rho :urgent again", &[], &catalog, false),
            Plan::Retry {
                failed: id(6),
                labels: vec![label("rho"), label("urgent")],
                directives: Default::default(),
            }
        );
    }

    struct NoLine;

    impl rho_gui_frame::Line for NoLine {
        fn text(&self) -> String {
            String::new()
        }

        fn start(&self, _text: &str) {}

        fn key(&self, _key: &KeyboardData) -> bool {
            false
        }

        fn view(&self) -> Element {
            rsx! {}
        }
    }

    /// A window with the frame alone, its runtime `current`'s.
    fn window() -> Element {
        rho_gui_frame::use_frame_root(NoLine, || {
            let db = rho_db::RhoDb::in_memory();
            rho_gui_frame::Start {
                attention: rho_ledger::attention::Attention::open(db.clone()),
                db,
                runtime: tokio::runtime::Handle::current(),
                systems: Vec::new(),
                hosts: Vec::new(),
                first: Address::new(rho_gui_frame::DESK, ""),
                font: rho_gui_frame::Font {
                    family: "Rho Font".to_owned(),
                    weight: 400,
                },
                theme: rho_gui_frame::Theme::OkSolarP3,
            }
        });
        rsx! {}
    }

    /// `resume interrupted threads` says `continue` in each thread a
    /// restart interrupted, on every host, and nowhere else; it leaves a
    /// draft written there as it was. A restart's card opens the one
    /// written in last, and the command is offered only while one waits.
    #[test]
    fn resuming_says_continue_in_each_interrupted_thread_and_keeps_drafts() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        let dom = {
            let _entered = runtime.enter();
            let mut dom = VirtualDom::new(window);
            dom.rebuild_in_place();
            dom
        };
        let frame: Frame = dom.in_scope(ScopeId::APP, consume_context);
        dom.in_scope(ScopeId::APP, || frame.publish(thread::Writing::default()));
        let (_dir, mut held) = mailbox(vec![
            posted(2, None, From::User, "clock drift"),
            posted(3, None, From::User, "lint the docs"),
            posted(4, None, From::User, "flaky test"),
            // Written in last of the two interrupted.
            posted(5, Some(4), From::User, "any news?"),
        ]);
        let thread = |n| ThreadId {
            host: HOST,
            message: id(n),
        };
        assert!(view::interrupted(&held, None).is_empty());
        let interrupted = ThreadWork::Interrupted { since: UnixMs(9) };
        held.heard(MailEvent::Work {
            host: HostId(0),
            threads: vec![
                (id(2), interrupted.clone()),
                (id(3), ThreadWork::StoppedByYou),
                (id(4), interrupted),
            ],
        });
        assert_eq!(view::interrupted(&held, None), [thread(4), thread(2)]);
        assert_eq!(view::interrupted(&held, Some(EndpointId([9; 32]))), []);
        held.set_draft(
            thread(2),
            rho_chat::draft::Draft {
                text: "half an answer".into(),
                ..Default::default()
            },
        );
        let mailbox = dom.in_runtime(|| Signal::new_in_scope(held, ScopeId::ROOT));
        dom.in_runtime(|| resume_interrupted(frame, mailbox));
        let said = |n| -> Vec<String> {
            mailbox
                .peek()
                .local_in(thread(n))
                .into_iter()
                .map(|(_, outgoing)| rho_agent_types::content_text(&outgoing.content))
                .collect()
        };
        assert_eq!(said(2), ["continue"]);
        assert_eq!(said(4), ["continue"]);
        assert!(said(3).is_empty(), "a stopped thread is not resumed");
        assert_eq!(mailbox.peek().draft(thread(2)).text, "half an answer");
        assert_eq!(
            frame.echo_line().as_deref(),
            Some("resumed 2 interrupted threads")
        );
    }

    /// A reply to a host that cannot be reached waits to go again, and
    /// goes again after the wait, while the window's own thread has no
    /// tokio runtime, as the window's event loop has none: the wait is made
    /// on the runtime the frame hands work to.
    #[test]
    fn a_reply_to_an_away_host_goes_again_after_a_wait() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        let mut dom = {
            let _entered = runtime.enter();
            let mut dom = VirtualDom::new(window);
            dom.rebuild_in_place();
            dom
        };
        let frame: Frame = dom.in_scope(ScopeId::APP, consume_context);
        dom.in_scope(ScopeId::APP, || frame.publish(thread::Writing::default()));
        let (_dir, mut held) = mailbox(vec![posted(2, None, From::User, "clock drift")]);
        let thread = ThreadId {
            host: HOST,
            message: id(2),
        };
        // The host is away: its link reaches no host.
        let delivery = held
            .reply(
                thread,
                Vec::new(),
                "still there?".into(),
                None,
                rho_chat::mailbox::Written::Draft,
            )
            .expect("sent at once");
        let mailbox = dom.in_runtime(|| Signal::new_in_scope(held, ScopeId::ROOT));
        // The window steps its tasks with no runtime entered.
        let step = |dom: &mut VirtualDom| {
            for _ in 0..8 {
                let _ = futures::FutureExt::now_or_never(dom.wait_for_work());
            }
        };
        let tasks = |runtime: &tokio::runtime::Runtime| runtime.metrics().num_alive_tasks();
        step(&mut dom);
        let idle = tasks(&runtime);
        dom.in_runtime(|| deliver(frame, mailbox, delivery));
        step(&mut dom);
        assert_eq!(tasks(&runtime), idle + 1, "it waits on the runtime");
        let wait = |by: Duration| runtime.block_on(async { tokio::time::sleep(by).await });
        wait(rho_chat::mailbox::RETRY_AFTER - Duration::from_millis(100));
        step(&mut dom);
        assert_eq!(tasks(&runtime), idle + 1, "still waiting");
        wait(Duration::from_millis(200));
        step(&mut dom);
        // It went again, was not answered again, and waits once more: had
        // it not gone again, nothing would wait.
        assert_eq!(tasks(&runtime), idle + 1, "it went again and waits again");
        let queued = dom.in_runtime(|| {
            (mailbox.peek().local_in(thread).into_iter())
                .map(|(_, outgoing)| rho_agent_types::content_text(&outgoing.content))
                .collect::<Vec<_>>()
        });
        assert_eq!(queued, ["still there?"], "queued all along");
    }

    /// Two Drafts, each with an editor, as two unsent threads' screens.
    fn drafting() -> Element {
        let options =
            || rho_gui_editor::Options::new(String::new(), rho_gui_editor::Height::Content);
        let editors = (
            rho_gui_editor::use_editor(options),
            rho_gui_editor::use_editor(options),
        );
        use_context_provider(|| editors);
        rsx! {}
    }

    /// Words typed after a start is sent, which the editor has a frame
    /// before the mailbox does, are written back before the host's answer
    /// is taken in: refused, the start's words stay its opening, apart,
    /// and what followed them stays the Draft.
    #[test]
    fn words_typed_after_a_start_are_kept_through_its_answer() {
        type Editors = (rho_gui_editor::TextEditor, rho_gui_editor::TextEditor);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dom = {
            let _entered = runtime.enter();
            let mut dom = VirtualDom::new(drafting);
            dom.rebuild_in_place();
            dom
        };
        let (mut after, mut other): Editors = dom.in_scope(ScopeId::APP, consume_context);
        let (_dir, mut held) = mailbox(Vec::new());
        let sent = held.new_unsent(Unsent::new(None, None));
        held.set_unsent_draft(
            sent,
            Draft {
                text: "go".into(),
                ..Draft::default()
            },
        );
        let _delivery = held
            .start_thread(sent, HOST, Vec::new(), Default::default(), "go".into())
            .expect("sent at once");
        let unsent = held.new_unsent(Unsent::new(None, None));
        dom.in_scope(ScopeId::APP, || {
            let mailbox = Signal::new_in_scope(held, ScopeId::ROOT);
            let writing = thread::Writing::default();
            writing.opened(sent, after);
            writing.opened(unsent, other);
            // Keys land in the editors before their screens write them back.
            after.set_text("and then");
            other.set_text("half");
            writing.write_back(mailbox);
            let drafted = |id| {
                (mailbox.peek().unsent(id))
                    .map(|unsent| (unsent.draft.text.clone(), unsent.reply.text.clone()))
            };
            assert_eq!(
                drafted(sent),
                Some(("go".to_owned(), "and then".to_owned())),
                "typed after the send"
            );
            assert_eq!(
                drafted(unsent),
                Some((String::new(), String::new())),
                "still written: its screen writes it back"
            );
            let mut answered = mailbox;
            let _ = answered
                .write()
                .delivered(HOST, Ok(Err("no label tide".to_owned())));
            assert_eq!(
                drafted(sent),
                Some(("go".to_owned(), "and then".to_owned())),
                "the start's words stay apart from what followed"
            );
            writing.write_back(mailbox);
            assert_eq!(
                drafted(sent),
                Some(("go".to_owned(), "and then".to_owned())),
                "refused, it is its screen's to write back"
            );
        });
    }

    /// A refused reply's echo names its thread, last, as the user may be
    /// in another by then; a refused start's says it did not start.
    #[test]
    fn a_refused_reply_echo_names_its_thread() {
        let (_dir, mailbox) = mailbox(vec![posted(2, None, From::User, "clock drift")]);
        let thread = ThreadId {
            host: HOST,
            message: id(2),
        };
        assert_eq!(
            refused_echo(&mailbox, Sent::Reply(thread), "thread is closed\nby lab"),
            "reply not sent: thread is closed · clock drift"
        );
        let gone = ThreadId {
            host: HOST,
            message: id(9),
        };
        assert_eq!(
            refused_echo(&mailbox, Sent::Reply(gone), "no agent in this thread"),
            "reply not sent: no agent in this thread"
        );
        assert_eq!(
            refused_echo(&mailbox, Sent::Unsent(UnsentId(4)), "no label tide"),
            "not started: no label tide"
        );
    }

    /// A `🔒` fork's about line quotes the entry it was forked from, and
    /// says so once that entry is deleted, rather than calling it a
    /// message.
    #[test]
    fn a_local_fork_is_about_the_entry_it_came_from() {
        let (_dir, mailbox) = mailbox(Vec::new());
        let entry = rho_local::EntryId(uuid::Uuid::new_v4());
        let at = jiff::Timestamp::from_second(1_800_000_000)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::UTC);
        let said = |minutes: i64, fact| rho_dealer::facts::Entry {
            device: rho_dealer::facts::Device([1; 16]),
            at: at
                .checked_add(jiff::SignedDuration::from_mins(minutes))
                .unwrap(),
            fact,
        };
        let mut marks = Marks::default();
        marks.apply([said(
            0,
            rho_dealer::facts::Fact::Wrote {
                note: entry.0,
                text: "pack the big bag".into(),
                created: at.timestamp(),
            },
        )]);
        let about = entry.address();
        assert_eq!(
            local::about(&mailbox, &marks, &about),
            "about · pack the big bag"
        );
        marks.apply([said(1, rho_dealer::facts::Fact::Deleted { note: entry.0 })]);
        assert_eq!(
            local::about(&mailbox, &marks, &about),
            "about · an entry not here"
        );
    }

    /// An entry a fork was forked from says its one tangent under it, by
    /// the fork's own name and its entries; no other entry says one.
    #[test]
    fn a_local_entry_says_the_tangent_forked_from_it() {
        let at = jiff::Timestamp::from_second(1_800_000_000)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::UTC);
        let said = |minutes: i64, fact| rho_dealer::facts::Entry {
            device: rho_dealer::facts::Device([1; 16]),
            at: at
                .checked_add(jiff::SignedDuration::from_mins(minutes))
                .unwrap(),
            fact,
        };
        let wrote = |minutes: i64, note: uuid::Uuid, text: &str| {
            said(
                minutes,
                rho_dealer::facts::Fact::Wrote {
                    note,
                    text: text.into(),
                    created: at
                        .checked_add(jiff::SignedDuration::from_mins(minutes))
                        .unwrap()
                        .timestamp(),
                },
            )
        };
        let about = |minutes: i64, entry: uuid::Uuid, thread: uuid::Uuid| {
            said(
                minutes,
                rho_dealer::facts::Fact::About {
                    node: rho_dealer::Address::note(entry),
                    about: Some(rho_dealer::Address::note(thread)),
                },
            )
        };
        let (thread, later) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let (fork, more) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let mut marks = Marks::default();
        marks.apply([
            wrote(0, thread, "pack for the trip"),
            about(1, later, thread),
            wrote(2, later, "and the charger"),
            said(
                3,
                rho_dealer::facts::Fact::Forked {
                    node: rho_dealer::Address::note(fork),
                    from: rho_dealer::Address::note(later),
                },
            ),
            wrote(4, fork, "which charger\nthe usb-c one"),
            about(5, more, fork),
            wrote(6, more, "and its cable"),
        ]);
        let read = rho_local::thread(&marks, LocalThreadId(thread));
        let messages = local::messages(&marks, read.as_ref(), None);
        let tangents: Vec<_> = (messages.iter())
            .map(|shown| (shown.text.as_str(), shown.tangent.clone()))
            .collect();
        assert_eq!(
            tangents,
            [
                ("pack for the trip", None),
                (
                    "and the charger",
                    Some(view::Tangent {
                        thread: ThreadKey::Local(LocalThreadId(fork)),
                        name: "which charger".into(),
                        messages: 2,
                    })
                ),
            ]
        );
    }

    /// A retry starts the thread again on its own host: `:host` naming
    /// that host, in any case, retries; naming another attached host, or
    /// a workspace only another has, refuses, never dropped and never sent
    /// elsewhere. A plain tag only another host has goes with it. `:host`
    /// naming no attached host is words.
    #[test]
    fn a_retry_goes_to_its_own_host_or_refuses() {
        let (_dir, mut mailbox) = mailbox(vec![
            posted(2, None, From::User, "fix the clock"),
            posted(3, Some(2), From::StartFailed, "no such repo"),
        ]);
        const MOON: EndpointId = EndpointId([9; 32]);
        mailbox.streams(HostId(1), "moon", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(1),
            endpoint: MOON,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        mailbox.heard(MailEvent::Records {
            host: HostId(1),
            records: vec![
                labelled(1, "tide", LabelBinding::Repo("github.com/acme/tide".into())),
                labelled(2, "urgent", LabelBinding::Tag),
            ],
        });
        let thread = ThreadKey::Remote(ThreadId {
            host: HOST,
            message: id(2),
        });
        let sending = Sending::of(&mailbox, thread, Where::Opening).unwrap();
        assert_eq!(sending, Sending::Retry(id(3)));
        let catalog = start::catalog(&mailbox, thread, Where::Opening).unwrap();
        assert_eq!(
            start::plan(
                sending,
                ":host LAB :dir ~/src/rho again",
                &[],
                &catalog,
                false
            ),
            Plan::Retry {
                failed: id(3),
                labels: Vec::new(),
                directives: rho_tokens::opening(":dir ~/src/rho", &[], &catalog).directives,
            }
        );
        assert_eq!(
            start::plan(
                sending,
                ":host moon :dir ~/src/rho again",
                &[],
                &catalog,
                false
            ),
            Plan::Refuse("a retry stays on lab · start a new thread with :host moon".into())
        );
        assert_eq!(
            start::plan(sending, ":tide again", &[], &catalog, false),
            Plan::Refuse("a retry stays on lab · start a new thread with :tide".into())
        );
        assert_eq!(
            start::plan(sending, ":urgent again", &[], &catalog, false),
            Plan::Retry {
                failed: id(3),
                labels: vec![label("urgent")],
                directives: Default::default(),
            }
        );
        assert_eq!(
            start::plan(
                sending,
                "how should :host mars behave",
                &[],
                &catalog,
                false
            ),
            Plan::Retry {
                failed: id(3),
                labels: Vec::new(),
                directives: Default::default(),
            }
        );
    }

    /// A new thread from a `:rho` thread holds nothing of it; the label
    /// written with words starts on the thread's host, and once sent, the
    /// Draft is the thread's next words.
    #[test]
    fn a_new_thread_starts_with_what_is_written_in_it() {
        let (_dir, mut mailbox) = mailbox(vec![
            labelled(1, "rho", LabelBinding::Dir("~/src/rho".into())),
            posted(2, None, From::User, "clock drift"),
            tagged(3, 2, &["rho"]),
        ]);
        let from = ThreadKey::Remote(ThreadId {
            host: HOST,
            message: id(2),
        });
        let unsent = mailbox.new_unsent(start::opened_from(&mailbox, Some(from)));
        let key = ThreadKey::Unsent(unsent);
        assert_eq!(thread::draft_of(&mailbox, key), Draft::default());
        let written = Draft {
            text: ":rho fix it".into(),
            pasted: Vec::new(),
            images: Vec::new(),
            ..Draft::default()
        };
        mailbox.set_unsent_draft(unsent, written.clone());
        assert_eq!(
            start::plan_of(&mailbox, key, Where::Draft, &written, false),
            Some(Plan::Start {
                host: HOST,
                labels: vec![label("rho")],
                directives: Default::default(),
            })
        );
        // Sent, its Draft is the thread's next words, which wait for it.
        mailbox.start_thread(
            unsent,
            HOST,
            Vec::new(),
            Default::default(),
            "fix it".into(),
        );
        let after = Draft {
            text: "and log".into(),
            pasted: Vec::new(),
            images: Vec::new(),
            ..Draft::default()
        };
        mailbox.set_unsent_draft(unsent, after.clone());
        assert_eq!(thread::draft_of(&mailbox, key), after);
        assert!(matches!(
            start::plan_of(&mailbox, key, Where::Draft, &after, true),
            Some(Plan::Refuse(_))
        ));
    }

    /// `new thread` from an unsent fork is opened from the fork's thread:
    /// blank, no tangent, and its `:` offers that thread's workspace, never
    /// the swarm the fork goes with.
    #[test]
    fn a_new_thread_from_an_unsent_fork_offers_no_swarm() {
        let agent = rho_agent_types::AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let (_dir, mut mailbox) = mailbox(vec![
            labelled(1, "tide", LabelBinding::Repo("github.com/acme/tide".into())),
            labelled(2, "roboman", LabelBinding::Swarm(agent)),
            posted(3, None, From::User, "clock drift"),
            tagged(4, 3, &["roboman", "tide"]),
            posted(5, Some(3), From::User, "deep in it"),
        ]);
        let thread = ThreadId {
            host: HOST,
            message: id(3),
        };
        let fork = mailbox.new_unsent(Unsent::new(
            Some(thread),
            Some(ThreadId {
                host: HOST,
                message: id(5),
            }),
        ));
        let unsent = start::opened_from(&mailbox, Some(ThreadKey::Unsent(fork)));
        assert_eq!(unsent.draft, Draft::default());
        assert_eq!((unsent.origin, unsent.under), (Some(thread), None));
        let id = mailbox.new_unsent(unsent);
        let catalog = start::catalog(&mailbox, ThreadKey::Unsent(id), Where::Draft).unwrap();
        assert_eq!(catalog.origin_workspace.as_deref(), Some("tide"));
    }

    /// A start refuses at once what can never go, and holds only on what
    /// sent again goes as words: two workspaces or a workspace beside a
    /// swarm are never words, while `:host` naming no host and `:repo`
    /// or `:dir` before a plain word are prose, held once.
    #[test]
    fn a_start_refuses_what_never_goes_without_holding_first() {
        let agent = rho_agent_types::AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let (_dir, mut mailbox) = mailbox(vec![
            labelled(1, "rho", LabelBinding::Dir("~/src/rho".into())),
            labelled(2, "tide", LabelBinding::Repo("github.com/acme/tide".into())),
            labelled(3, "roboman", LabelBinding::Swarm(agent)),
            labelled(4, "urgent", LabelBinding::Tag),
        ]);
        let unsent = mailbox.new_unsent(Unsent::new(None, None));
        let key = ThreadKey::Unsent(unsent);
        let catalog = start::catalog(&mailbox, key, Where::Draft).unwrap();
        let plan = |text: &str, held: bool| start::plan(Sending::Start, text, &[], &catalog, held);
        for (text, unknown) in [
            ("how should :host behave", ":host behave"),
            ("why does :repo register a label", ":repo"),
            ("so :dir works", ":dir"),
        ] {
            assert_eq!(
                plan(text, false),
                Plan::Unknown(format!("unknown {unknown} · enter again sends as words"))
            );
            assert_eq!(
                plan(text, true),
                Plan::Start {
                    host: HOST,
                    labels: Vec::new(),
                    directives: Default::default(),
                }
            );
        }
        for held in [false, true] {
            assert_eq!(
                plan(":rho :tide go", held),
                Plan::Refuse("pick one workspace: :rho or :tide".into())
            );
            assert_eq!(
                plan(":roboman :model sol-high go", held),
                Plan::Refuse(
                    ":roboman brings its own workspace and model · drop :model sol-high".into()
                )
            );
        }
        assert_eq!(
            plan(":roboman :urgent go", false),
            Plan::Start {
                host: HOST,
                labels: vec![label("roboman"), label("urgent")],
                directives: Default::default(),
            }
        );
    }

    /// Places says an unsent thread is `unsent` while it is written,
    /// `queued` once sent, until its host has it, and `failed` once its
    /// host refused it, until it is sent again.
    #[test]
    fn a_sent_unsent_thread_is_queued_among_the_places() {
        let (_dir, mut mailbox) = mailbox(Vec::new());
        let writing = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(
            writing,
            Draft {
                text: "half".into(),
                pasted: Vec::new(),
                images: Vec::new(),
                ..Draft::default()
            },
        );
        let refused = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(
            refused,
            Draft {
                text: ":tide go".into(),
                ..Draft::default()
            },
        );
        mailbox.start_thread(refused, HOST, Vec::new(), Default::default(), "go".into());
        let _ = mailbox.delivered(HOST, Ok(Err("no label tide".to_owned())));
        let sent = mailbox.new_unsent(Unsent::new(None, None));
        mailbox.set_unsent_draft(
            sent,
            Draft {
                text: "go".into(),
                pasted: Vec::new(),
                images: Vec::new(),
                ..Draft::default()
            },
        );
        mailbox.start_thread(sent, HOST, Vec::new(), Default::default(), "go".into());
        let Finds::Moved { listed, .. } = find(
            &mailbox,
            &Marks::default(),
            &local::Locals::default(),
            &mut Rows::default(),
        ) else {
            panic!("the rows are made at once");
        };
        let status = |id: UnsentId| {
            listed
                .iter()
                .find(|found| found.address == id.address())
                .and_then(|found| found.thread.as_ref()?.status.clone())
        };
        assert_eq!(status(writing).as_deref(), Some("unsent"));
        assert_eq!(status(sent).as_deref(), Some("queued"));
        assert_eq!(status(refused).as_deref(), Some("failed"));
    }

    /// A screen's in-place editor, as a thread's provides it.
    fn rewriting() -> Element {
        let editor = rho_gui_editor::use_editor(|| {
            rho_gui_editor::Options::new(String::new(), rho_gui_editor::Height::Content)
        });
        use_context_provider(|| thread::in_place::Rewrite {
            editing: Signal::new(None),
            editor,
        });
        rsx! {}
    }

    /// The entries of a `🔒` thread, newest first, as its screen shows
    /// them, and their words.
    fn entries(marks: &Marks, thread: LocalThreadId) -> Vec<(Rc<view::Shown>, String)> {
        let thread = rho_local::thread(marks, thread);
        let shown = local::messages(marks, thread.as_ref(), None);
        shown
            .iter()
            .map(|shown| (shown.clone(), shown.text.clone()))
            .collect()
    }

    /// A `🔒` entry is written again in place, apart from the Draft:
    /// `escape` leaves the entry and the Draft as they were to the byte,
    /// even with other words in the Draft; saved, the entry's words are
    /// replaced where it stands and the Draft is untouched; saved empty,
    /// the entry is deleted, and `space u` brings back its exact words.
    #[test]
    fn a_local_entry_is_written_again_in_place_apart_from_the_draft() {
        use thread::in_place::{Rewrite, Rewriting, Saved};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dom = {
            let _entered = runtime.enter();
            let mut dom = VirtualDom::new(rewriting);
            dom.rebuild_in_place();
            dom
        };
        let rewrite: Rewrite = dom.in_scope(ScopeId::APP, consume_context);
        let (mut attention, _ledger) =
            rho_ledger::attention::Attention::open(rho_db::RhoDb::in_memory());
        let (_dir, mut mailbox) = mailbox(Vec::new());
        let sealed = LocalThreadId(uuid::Uuid::from_u128(11));
        let key = ThreadKey::Local(sealed);
        let words = "pack the big bag\n  and the  charger ";
        attention.say(rho_local::send(
            &attention.marks,
            sealed,
            None,
            "clinic".into(),
        ));
        attention.say(rho_local::send(
            &attention.marks,
            sealed,
            None,
            words.into(),
        ));
        let draft = Draft {
            text: "half a thought, \n".into(),
            pasted: vec![0..4],
            images: Vec::new(),
            ..Draft::default()
        };
        mailbox.set_local_draft(sealed, draft.clone());
        let shown = entries(&attention.marks, sealed);
        assert_eq!(shown.len(), 2);
        let (newest, _) = shown
            .iter()
            .find(|(_, text)| text == words)
            .unwrap()
            .clone();
        let (oldest, _) = shown
            .iter()
            .find(|(_, text)| text == "clinic")
            .unwrap()
            .clone();
        let entry = local::entry(&newest).unwrap();
        // The words of `entry` as the thread now shows them, if it does.
        let words_of = |marks: &Marks| {
            (entries(marks, sealed).into_iter())
                .find(|(shown, _)| local::entry(shown) == Some(entry))
                .map(|(_, text)| text)
        };
        assert_eq!(
            Rewriting::of(&mailbox, key, &newest),
            Some(Rewriting::Entry(entry))
        );

        // `enter`, words typed, then `escape`.
        dom.in_scope(ScopeId::APP, || {
            assert!(rewrite.begin(&mailbox, key, &newest));
            assert_eq!(rewrite.editor.text(), words, "its words to write again");
            let mut editor = rewrite.editor;
            editor.set_text("pack nothing");
            rewrite.end();
            assert_eq!(rewrite.what(), None);
        });
        assert_eq!(
            mailbox.local_draft(sealed),
            &draft,
            "the Draft is as it was"
        );
        assert_eq!(
            words_of(&attention.marks).as_deref(),
            Some(words),
            "so is the entry"
        );

        // Saved: replaced where it stands, the Draft untouched.
        let saved = |mailbox: &mut Mailbox, marks: &Marks, text: &str| {
            let written = Draft {
                text: text.into(),
                ..Draft::default()
            };
            match thread::in_place::save(
                mailbox,
                marks,
                key,
                Rewriting::Entry(entry),
                written,
                false,
                0,
            ) {
                Saved::Done(done) => done,
                _ => panic!("a 🔒 entry always saves"),
            }
        };
        let done = saved(&mut mailbox, &attention.marks, "pack the small bag");
        assert_eq!(done.deleted, None);
        attention.say(done.writes);
        let now = entries(&attention.marks, sealed);
        assert_eq!(now.len(), 2, "no entry more");
        assert_eq!(
            words_of(&attention.marks).as_deref(),
            Some("pack the small bag")
        );
        assert!(
            now.iter()
                .any(|(shown, text)| shown.key == oldest.key && text == "clinic")
        );
        assert_eq!(mailbox.local_draft(sealed), &draft);

        // Saved empty: deleted, and `space u` says its words again.
        let done = saved(&mut mailbox, &attention.marks, "  \n");
        assert_eq!(done.deleted, Some(entry));
        let (taken, _) = attention.say(done.writes);
        assert_eq!(words_of(&attention.marks), None, "deleted");
        assert_eq!(entries(&attention.marks, sealed).len(), 1);
        assert_eq!(mailbox.local_draft(sealed), &draft);
        attention.say(
            taken
                .into_iter()
                .map(rho_ledger::attention::Takeback::write)
                .collect(),
        );
        assert_eq!(
            words_of(&attention.marks).as_deref(),
            Some("pack the small bag"),
            "its exact words, back"
        );
    }

    /// A queued start's opening, written again with another `:host`, goes
    /// to that host alone, once, in place of what waited; its Draft, what
    /// followed it, stays.
    #[test]
    fn a_queued_start_written_again_goes_to_the_host_it_now_names() {
        use thread::in_place::{Rewriting, Saved};
        let (_dir, mut mailbox) = mailbox(Vec::new());
        const MOON: EndpointId = EndpointId([9; 32]);
        mailbox.streams(HostId(1), "moon", None, &Link::detached());
        mailbox.heard(MailEvent::Hello {
            host: HostId(1),
            endpoint: MOON,
            head: ChatSeq(0),
            fresh: false,
            runtimes: RuntimeCatalogue::host(),
        });
        let id = mailbox.new_unsent(Unsent::new(None, None));
        let key = ThreadKey::Unsent(id);
        let opening = Draft {
            text: "audit the retries".into(),
            ..Draft::default()
        };
        mailbox.set_unsent_draft(id, opening.clone());
        let Some(Plan::Start { host, .. }) =
            start::plan_of(&mailbox, key, Where::Draft, &opening, false)
        else {
            panic!("it starts");
        };
        assert_eq!(host, HOST, "the first attached host");
        mailbox.start_thread(
            id,
            HOST,
            Vec::new(),
            Default::default(),
            "audit the retries".into(),
        );
        // The host is away: the start waits for it.
        let _ = mailbox.delivered(HOST, Err(anyhow::anyhow!("unreachable")));
        let after = Draft {
            text: "and log them".into(),
            ..Draft::default()
        };
        mailbox.set_unsent_draft(id, after.clone());
        let (_, opened, _) = thread::unsent_opened(mailbox.unsent(id).unwrap());
        let shown = opened.iter().next().expect("its opening stands").clone();
        assert_eq!(
            Rewriting::of(&mailbox, key, &shown),
            Some(Rewriting::Opening)
        );
        let written = Draft {
            text: ":host moon audit the retries".into(),
            ..Draft::default()
        };
        let saved = thread::in_place::save(
            &mut mailbox,
            &Marks::default(),
            key,
            Rewriting::Opening,
            written,
            false,
            0,
        );
        let Saved::Done(done) = saved else {
            panic!("it goes");
        };
        let delivery = done.delivery.expect("to moon at once");
        assert_eq!(delivery.endpoint, MOON);
        assert!(mailbox.redeliver(HOST).is_none(), "lab has nothing waiting");
        assert!(
            mailbox.redeliver(MOON).is_none(),
            "moon has it once, on its way"
        );
        let unsent = mailbox.unsent(id).unwrap();
        assert_eq!(unsent.state, rho_chat::draft::UnsentState::Sending(MOON));
        assert_eq!(unsent.writing(), &after, "the Draft stays what followed");
    }

    /// A host's thread whose start failed takes no reply from its Draft:
    /// its opening words, written again in place, start it again, with
    /// their directives, on its own host, and leave the Draft as it was.
    #[test]
    fn a_failed_start_is_started_again_from_its_opening_written_again() {
        use thread::in_place::{Rewriting, Saved};
        let (_dir, mut mailbox) = mailbox(vec![
            posted(2, None, From::User, ":model fable-high fix the clock"),
            posted(3, Some(2), From::StartFailed, "no model fable-high"),
        ]);
        let thread = ThreadId {
            host: HOST,
            message: id(2),
        };
        let key = ThreadKey::Remote(thread);
        let draft = Draft {
            text: "also the docs".into(),
            ..Draft::default()
        };
        mailbox.set_draft(thread, draft.clone());
        assert_eq!(
            start::plan_of(&mailbox, key, Where::Draft, &draft, false),
            Some(Plan::Refuse(
                "not started · enter on its opening words to write them again".into()
            ))
        );
        let opened = mailbox.chat(HOST).unwrap().message(id(2)).unwrap().clone();
        let shown = view::Shown {
            key: "2".into(),
            id: Some(thread),
            voice: None,
            from: From::User,
            at: opened.at,
            text: rho_agent_types::content_text(&opened.content),
            version: 0,
            rows: 1,
            images: Default::default(),
            pasted: Vec::new(),
            standing: view::Standing::Logged,
            flash: None,
            tangent: None,
        };
        assert_eq!(
            Rewriting::of(&mailbox, key, &shown),
            Some(Rewriting::Opening)
        );
        let written = Draft {
            text: ":model sol-high fix the clock".into(),
            ..Draft::default()
        };
        let saved = thread::in_place::save(
            &mut mailbox,
            &Marks::default(),
            key,
            Rewriting::Opening,
            written,
            false,
            0,
        );
        assert!(matches!(saved, Saved::Done(done) if done.moved));
        let sent: Vec<_> = (mailbox.local_in(thread).into_iter())
            .map(|(_, outgoing)| {
                let text = rho_agent_types::content_text(&outgoing.content);
                (text, outgoing.delivery.clone())
            })
            .collect();
        assert_eq!(
            sent,
            [(
                ":model sol-high fix the clock".to_owned(),
                rho_chat::outbox::Delivery::Retry {
                    thread: id(2),
                    failed_start: id(3),
                    directives: rho_agent_types::Directives {
                        model: Some(rho_agent_types::RuntimeLabel::parse("sol-high").unwrap()),
                        ..Default::default()
                    },
                },
            )]
        );
        assert_eq!(mailbox.draft(thread), &draft, "the Draft as it was");
        assert_eq!(Rewriting::of(&mailbox, key, &shown), None, "retrying");
    }
}
