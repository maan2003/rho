//! Chat in rho-gui: the threads on every attached host, one thread
//! top to bottom with its draft at the bottom, and replies sent through
//! the outbox (`product/chat.md`).
//!
//! The system owns two kinds of place: `threads:`, the list of every
//! thread, newest first, and `thread:<endpoint>/<message>`, one thread.
//! It makes the one [`Mailbox`] and publishes it at the root as a
//! `Signal<Mailbox>`, for the systems that read the mail (the desk's
//! cards, the agents' asks).
//!
//! The mail copy on disk can be hundreds of megabytes; folding it takes
//! seconds. So the mailbox opens with what hosts need to attach
//! (`Mailbox::start`), the window draws at once, the logs are folded on a
//! thread of their own, and the screens say `reading the mail…` until
//! they are in.

mod list;
mod projects;
mod thread;
mod view;

use std::rc::Rc;
use std::sync::Arc;

use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_chat::ThreadId;
use rho_chat::mailbox::{Delivery, Mailbox};
use rho_chat::stream::MailEvent;
use rho_dealer::{Addressed as _, Claim, Marks};
use rho_gui_frame::{Address, Command, Found, Frame, Project, ScreenProps, Spelling, System};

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
    Rc::new(Chat { mailbox, frame })
}

struct Chat {
    mailbox: Signal<Mailbox>,
    frame: Frame,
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
    &projects::NEW_PROJECT,
    &projects::RENAME_PROJECT,
    &projects::RETIRE_PROJECT,
    &projects::SET_PROJECT_MODE,
    &projects::SET_PROJECT_PLACE,
    &projects::SET_PROJECT_RUNTIME,
];

impl System for Chat {
    fn kinds(&self) -> &'static [&'static str] {
        &[THREADS, ThreadId::KIND]
    }

    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        if address.kind() == THREADS {
            return Some(list::Threads);
        }
        ThreadId::from_address(address)?;
        Some(thread::Thread)
    }

    fn css(&self) -> &'static str {
        include_str!("chat.css")
    }

    fn title(&self, address: &Address) -> Option<String> {
        if address.kind() == THREADS {
            return Some("threads".to_owned());
        }
        let id = ThreadId::from_address(address)?;
        self.mailbox.peek().chat(id.host)?.name(id.message)
    }

    fn streams(&self, host: HostId, name: &str, link: &Link) -> Vec<Arc<dyn HostStream>> {
        let mut mailbox = self.mailbox;
        mailbox.write().streams(host, name, link)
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
        let mailbox = self.mailbox.peek();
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
        view::project(&self.mailbox.peek(), address)
    }

    fn host(&self, address: &Address) -> Option<HostId> {
        let id = ThreadId::from_address(address)?;
        self.mailbox.peek().host_of(id.host)
    }

    fn commands(&self, frame: Frame) -> Vec<Command> {
        let mut commands = vec![Command::new(&OPEN_THREADS, |frame, _, _| {
            frame.open(threads())
        })];
        commands.extend(projects::commands(self.mailbox, frame));
        commands
    }

    fn find(&self) -> Vec<Found> {
        view::threads(&self.mailbox.peek())
            .into_iter()
            .map(|row| Found {
                address: row.id.address(),
                title: row.name,
                description: row
                    .work
                    .map_or_else(String::new, |work| work.words().to_owned()),
                recency: row.latest.0,
                also: vec![row.project],
            })
            .collect()
    }

    fn claims(&self, marks: &Marks, now: jiff::Timestamp) -> Vec<Claim> {
        self.mailbox.read().claims(marks, now)
    }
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
