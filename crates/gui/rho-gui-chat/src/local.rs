//! `🔒` local threads in the window (`notes.md`): sealed chat threads
//! the user's ledger holds, which no host is ever sent. Their rows in
//! `Places`, their words for its search, their reminders for the Desk,
//! and how a thread's entries read as messages. What is sent from one is
//! [`rho_local::send`]'s; nothing here reaches a host.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use rho_agent_types::{Address as From, UnixMs};
use rho_chat::ThreadId;
use rho_chat::mailbox::Mailbox;
use rho_dealer::{Addressed as _, Claim, Marks, MarksRevision};
use rho_gui_frame::{
    Found, FoundText, FoundThread, SearchPoint, TextIndex, TextKind, TextSearch, TextTarget,
};
use rho_local::{EntryId, LocalThread, LocalThreadId, LocalThreads, Placed, PlacedThreads, SEALED};
use rho_places::Zone;

use crate::key::ThreadKey;
use crate::view::{Messages, Shown, Standing, Tangent, text_rows};

/// What a local thread is called wherever it is named, `🔒` first.
pub(crate) fn title(thread: Option<&LocalThread>) -> String {
    format!("{SEALED} {}", name(thread))
}

/// Its subject alone, as its own title row says it, before its labels
/// and its `🔒`.
pub(crate) fn name(thread: Option<&LocalThread>) -> &str {
    thread.map_or(rho_local::UNTITLED, |thread| thread.title.as_str())
}

/// A thread's entries as its screen reads them, oldest first, each the
/// user's, keyed by its own note's address. The oldest of an old private
/// reply or a fork says quietly what it is about, `about`, above its
/// words; an entry forked from says its tangent under them.
pub(crate) fn messages(
    marks: &Marks,
    thread: Option<&LocalThread>,
    about: Option<String>,
) -> Messages {
    let Some(thread) = thread else {
        return Messages::default();
    };
    let tangents = rho_local::tangents(marks);
    let tangent = |entry: &EntryId| {
        let fork = rho_local::thread(marks, *tangents.get(entry)?)?;
        Some(Tangent {
            thread: ThreadKey::Local(fork.id),
            name: fork.title,
            messages: fork.entries.len(),
        })
    };
    let mut about = about;
    let shown: Rc<[Rc<Shown>]> = thread
        .entries
        .iter()
        .rev()
        .map(|entry| {
            let at = entry.written.as_millisecond().max(0) as u64;
            Rc::new(Shown {
                key: entry.id.address().to_string(),
                id: None,
                voice: about.take(),
                from: From::User,
                at: UnixMs(at),
                text: entry.text.clone(),
                version: at,
                rows: text_rows(&entry.text),
                images: Default::default(),
                pasted: Vec::new(),
                standing: Standing::Logged,
                flash: None,
                tangent: tangent(&entry.id),
            })
        })
        .collect();
    Messages::new(vec![shown])
}

/// What a thread is about, as the quiet line above its oldest entry says
/// it: `about · ` the first words of the entry a fork was forked from,
/// while it has words, or of the message an old private reply was written
/// under, which the mail holds while that message's host is attached.
pub(crate) fn about(mailbox: &Mailbox, marks: &Marks, about: &rho_dealer::Address) -> String {
    let (text, gone) = match EntryId::from_address(about) {
        Some(_) => (
            marks.note(about).and_then(|entry| entry.body.clone()),
            "about · an entry not here",
        ),
        None => (
            ThreadId::from_address(about).and_then(|id| {
                let mail = mailbox.chat(id.host)?.message(id.message)?;
                Some(rho_agent_types::content_text(&mail.content))
            }),
            "about · a message not here",
        ),
    };
    match text {
        Some(text) => format!(
            "about · {}",
            rho_local::excerpt(rho_places::snippet::unticked(&text).split_whitespace())
        ),
        None => gone.to_owned(),
    }
}

/// The entry a message of a local thread's screen is.
pub(crate) fn entry(shown: &Shown) -> Option<EntryId> {
    EntryId::from_address(&rho_dealer::Address::parse(&shown.key)?)
}

/// What the window keeps of the local threads between asks.
#[derive(Default)]
pub(crate) struct Locals {
    /// Where the marks stood when `Places` last took the threads.
    listed: Cell<Option<MarksRevision>>,
    /// Where they stood when `index` was brought up to them.
    indexed: Cell<Option<MarksRevision>>,
    /// Every entry's words, kept between searches.
    index: RefCell<TextIndex<EntryId>>,
    claims: RefCell<LocalThreads>,
}

fn row(placed: Placed) -> Rc<Found> {
    Rc::new(Found {
        address: placed.thread.address(),
        title: format!("{SEALED} {}", placed.title),
        description: "local".to_owned(),
        thread: Some(FoundThread {
            status: Some(placed.status),
            work: None,
            zone: Zone::Local,
            unsent: false,
        }),
        recency: placed.recency,
        also: Vec::new(),
    })
}

impl Locals {
    /// The threads that moved since `Places` last took them, and those
    /// gone, onto `listed` and `gone`.
    pub(crate) fn find(
        &self,
        marks: &Marks,
        listed: &mut Vec<Rc<Found>>,
        gone: &mut Vec<rho_dealer::Address>,
    ) {
        let was = self.listed.replace(Some(marks.revision()));
        if was == Some(marks.revision()) {
            return;
        }
        match rho_local::placed(marks, was) {
            PlacedThreads::Every(every) => listed.extend(every.into_iter().map(row)),
            PlacedThreads::Moved { placed, gone: went } => {
                listed.extend(placed.into_iter().map(row));
                gone.extend(went.iter().map(LocalThreadId::address));
            }
        }
    }

    /// Every due reminder, as a card.
    pub(crate) fn claims(&self, marks: &Marks) -> Vec<Arc<Claim>> {
        self.claims.borrow_mut().claims(marks)
    }

    /// Every entry's words, for a search that includes `local:`.
    pub(crate) fn text_sources(&self, marks: &Marks, search: &mut TextSearch) {
        if !search.includes(TextKind::Local) {
            return;
        }
        let mut index = self.index.borrow_mut();
        let was = self.indexed.replace(Some(marks.revision()));
        if was != Some(marks.revision()) {
            rho_local::index(marks, was, &mut index);
        }
        search.add(index.clone(), |entry| TextTarget::Local(entry.address()));
    }

    /// Says what a hit in an entry is: the line in its thread.
    pub(crate) fn presenter(
        &self,
    ) -> impl FnMut(&rho_places::TextHit, &Marks) -> Option<FoundText> + use<> {
        let index = self.index.borrow().clone();
        move |hit, marks| {
            let TextTarget::Local(address) = &hit.target else {
                return None;
            };
            let entry = EntryId::from_address(address)?;
            if !hit.is_from(&index, &entry) {
                return None;
            }
            let thread = rho_local::entry_of(marks, entry)?;
            Some(FoundText {
                address: thread.address(),
                title: title(rho_local::thread(marks, thread).as_ref()),
                line: hit.line().to_owned(),
                point: SearchPoint::Message {
                    message: address.clone(),
                    line: hit.row,
                },
            })
        }
    }
}
