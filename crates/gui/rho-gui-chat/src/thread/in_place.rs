//! Words already in a thread written again in place (`chat.flow Answer a
//! message`, `notes`, `chat.flow Start a thread`): one editor, in the
//! message's own place, apart from the thread's Draft, which it never
//! touches. `enter` on a message that can be written again makes it
//! editable where it stands, in `INS`; `enter` saves it as it now reads
//! and `escape` in `NOR` leaves it as it was.
//!
//! What can be: a reply its host refused (`not sent`), which goes again;
//! a `🔒` entry, which saving replaces (last writer wins per entry) and
//! saving empty deletes, for `space u` to bring back; and the opening
//! words of a start that has not begun, which go again as they now read:
//! a start still `queued` on this device replaces what waits, its
//! `:tokens` choosing again, maybe another host; a start its host refused
//! is sent again; and a host's thread whose start failed starts again
//! with them, as a retry.

use dioxus_native::prelude::*;
use rho_chat::draft::Draft;
use rho_chat::mailbox::{Delivery, Mailbox, Written};
use rho_chat::outbox::OutgoingId;
use rho_dealer::Marks;
use rho_dealer::facts::Seen;
use rho_gui_editor::TextEditor;
use rho_ledger::attention::Write;
use rho_local::EntryId;

use crate::key::ThreadKey;
use crate::local;
use crate::start::{self, Plan, Where};
use crate::view::{Shown, Standing};

/// What is being written again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rewriting {
    /// A reply its host refused.
    Reply(OutgoingId),
    /// A `🔒` entry.
    Entry(EntryId),
    /// The thread's opening words, while its start has not begun.
    Opening,
}

impl Rewriting {
    /// What `shown`, a message of `key`'s thread, is to write again, if
    /// it can be.
    pub(crate) fn of(mailbox: &Mailbox, key: ThreadKey, shown: &Shown) -> Option<Self> {
        match (key, &shown.standing) {
            (ThreadKey::Local(_), _) => local::entry(shown).map(Self::Entry),
            (ThreadKey::Remote(_), Standing::Refused { reply, .. }) => Some(Self::Reply(*reply)),
            (ThreadKey::Unsent(_), Standing::Sending | Standing::Failed { .. }) => {
                Some(Self::Opening)
            }
            (ThreadKey::Remote(thread), Standing::Logged)
                if shown.id == Some(thread)
                    && shown.from == rho_agent_types::Address::User
                    && mailbox.failed_start(thread).is_some() =>
            {
                Some(Self::Opening)
            }
            _ => None,
        }
    }

    /// The words it starts from, as they stand, with their images; `None`
    /// once it is gone.
    fn words(self, mailbox: &Mailbox, key: ThreadKey, shown: &Shown) -> Option<Draft> {
        match (self, key) {
            (Self::Reply(reply), ThreadKey::Remote(thread)) => mailbox.refused(thread, reply),
            (Self::Opening, ThreadKey::Unsent(id)) => Some(mailbox.unsent(id)?.draft.clone()),
            (Self::Entry(_), ThreadKey::Local(_)) | (Self::Opening, ThreadKey::Remote(_)) => {
                Some(Draft {
                    text: shown.text.clone(),
                    ..Draft::default()
                })
            }
            _ => None,
        }
    }

    /// The quiet line under it while it is written again.
    fn hint(self, key: ThreadKey, shown: &Shown) -> String {
        const AGAIN: &str = "enter sends it again, escape leaves it";
        match (self, &shown.standing) {
            (Self::Reply(_), Standing::Refused { reason, .. }) => {
                format!("not sent · {reason} · {AGAIN}")
            }
            (Self::Entry(_), _) => "enter saves it, escape leaves it".to_owned(),
            (Self::Opening, Standing::Failed { reason }) => format!("failed · {reason} · {AGAIN}"),
            (Self::Opening, _) => match key {
                ThreadKey::Unsent(_) => {
                    "queued · enter sends it as it now reads, escape leaves it".to_owned()
                }
                _ => "failed · enter starts it again, escape leaves it".to_owned(),
            },
            (Self::Reply(_), _) => AGAIN.to_owned(),
        }
    }

    /// Where its words are written, for what sending them does.
    fn at(self) -> Where {
        match self {
            Self::Reply(_) => Where::Refused,
            Self::Entry(_) | Self::Opening => Where::Opening,
        }
    }
}

/// One message written again, and the message it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Editing {
    pub(crate) what: Rewriting,
    /// The message's key in the thread's page ([`Shown::key`]).
    key: String,
    hint: String,
    /// The words it was, with their images, which go with it again.
    was: Draft,
}

/// The message being written again in place, while one is, and the editor
/// it is written in, which its message shows in place of its words.
#[derive(Clone, Copy)]
pub(crate) struct Rewrite {
    pub(crate) editing: Signal<Option<Editing>>,
    pub(crate) editor: TextEditor,
}

impl Rewrite {
    /// What is being written again, if anything is.
    pub(crate) fn what(self) -> Option<Rewriting> {
        self.editing.peek().as_ref().map(|editing| editing.what)
    }

    /// The quiet line under the message `key` while it is the one written
    /// again. Reading it subscribes.
    pub(crate) fn hint(self, key: &str) -> Option<String> {
        let editing = self.editing.read();
        let editing = editing.as_ref().filter(|editing| editing.key == key)?;
        Some(editing.hint.clone())
    }

    /// `enter` on `shown`: it is written again in place, the editor
    /// holding its words, if it can be. Nothing else changes: the Draft
    /// and the message stay as they are until it is saved.
    pub(crate) fn begin(self, mailbox: &Mailbox, key: ThreadKey, shown: &Shown) -> bool {
        let Some(what) = Rewriting::of(mailbox, key, shown) else {
            return false;
        };
        let Some(was) = what.words(mailbox, key, shown) else {
            return false;
        };
        let (mut editing, mut editor) = (self.editing, self.editor);
        editor.set_text(&was.text);
        editor.set_pasted(was.pasted.clone());
        editor.select(was.text.len(), was.text.len());
        editing.set(Some(Editing {
            what,
            key: shown.key.clone(),
            hint: what.hint(key, shown),
            was,
        }));
        true
    }

    /// Its words as the editor now holds them, with the images it had.
    pub(crate) fn written(self) -> Option<(Rewriting, Draft)> {
        let editing = self.editing.peek();
        let editing = editing.as_ref()?;
        Some((
            editing.what,
            Draft {
                text: self.editor.text(),
                pasted: self.editor.pasted(),
                images: editing.was.images.clone(),
                changed: editing.was.changed,
            },
        ))
    }

    /// Writing again ends, the message as it was.
    pub(crate) fn end(self) {
        let (mut editing, mut editor) = (self.editing, self.editor);
        editing.set(None);
        editor.set_text("");
    }
}

/// What saving words written again did.
pub(crate) enum Saved {
    /// Nothing changed and it is still being written: why, for the echo
    /// line.
    Stays(String),
    /// Nothing changed this once, for tokens nothing knows: why. Saved
    /// again as they are, they are words.
    Held(String),
    /// It is saved, and writing it again ends.
    Done(Done),
}

/// What a save leaves for the window to do.
#[derive(Default)]
pub(crate) struct Done {
    /// The `🔒` writes to say.
    pub(crate) writes: Vec<Write>,
    /// The entry the writes delete, for `space u` to bring back.
    pub(crate) deleted: Option<EntryId>,
    /// What goes to a host.
    pub(crate) delivery: Option<Delivery>,
    pub(crate) echo: Option<String>,
    /// The words went to the top of the thread, as a new message.
    pub(crate) moved: bool,
}

/// Saves `written`, `what` in `key`'s thread written again (`held`: the
/// user was told of its unknown tokens on this very text; `through`: how
/// far the user read the thread, which a reply settles).
pub(crate) fn save(
    mailbox: &mut Mailbox,
    marks: &Marks,
    key: ThreadKey,
    what: Rewriting,
    written: Draft,
    held: bool,
    through: u64,
) -> Saved {
    let text = written.text.trim().to_owned();
    let delivered = |delivery: Option<Delivery>, moved| {
        Saved::Done(Done {
            delivery,
            moved,
            ..Done::default()
        })
    };
    match (key, what) {
        (ThreadKey::Local(thread), Rewriting::Entry(entry)) => Saved::Done(Done {
            deleted: text.is_empty().then_some(entry),
            writes: rho_local::send(marks, thread, Some(entry), text),
            ..Done::default()
        }),
        (ThreadKey::Remote(thread), Rewriting::Reply(reply)) if text.is_empty() => {
            mailbox.drop_refused(thread, reply);
            Saved::Done(Done {
                echo: Some("dropped the reply".to_owned()),
                ..Done::default()
            })
        }
        (_, Rewriting::Reply(_) | Rewriting::Opening) if text.is_empty() => {
            Saved::Stays("nothing written · escape leaves it as it was".to_owned())
        }
        (ThreadKey::Remote(thread), Rewriting::Reply(_) | Rewriting::Opening) => {
            let written_in = match what {
                Rewriting::Reply(reply) => Written::Refused(reply),
                _ => Written::Opening,
            };
            match start::plan_of(mailbox, key, what.at(), &written, held) {
                None => Saved::Done(Done::default()),
                Some(Plan::Refuse(why)) => Saved::Stays(why),
                Some(Plan::Unknown(why)) => Saved::Held(why),
                Some(Plan::Reply { labels }) => delivered(
                    mailbox.reply(thread, labels, text, Some(Seen::Topic(through)), written_in),
                    true,
                ),
                Some(Plan::Retry {
                    failed,
                    labels,
                    directives,
                }) => delivered(
                    mailbox.retry_start(thread, failed, labels, directives, text, written_in),
                    true,
                ),
                Some(Plan::Start { .. } | Plan::Tangent { .. }) => Saved::Done(Done::default()),
            }
        }
        (ThreadKey::Unsent(id), Rewriting::Opening) => {
            let plan = start::plan_of(mailbox, key, Where::Opening, &written, held);
            let plan = match plan {
                None => return Saved::Done(Done::default()),
                Some(Plan::Refuse(why)) => return Saved::Stays(why),
                Some(Plan::Unknown(why)) => return Saved::Held(why),
                Some(plan) => plan,
            };
            if let Err(on_its_way) = mailbox.write_opening_again(id, written) {
                let host = on_its_way.map_or_else(String::new, |host| mailbox.host_name(host));
                return Saved::Stays(format!("on its way to {host} already"));
            }
            let delivery = match plan {
                Plan::Start {
                    host,
                    labels,
                    directives,
                } => mailbox.start_thread(id, host, labels, directives, text),
                Plan::Tangent { labels } => mailbox.send_tangent(id, labels, text),
                _ => None,
            };
            delivered(delivery, false)
        }
        _ => Saved::Done(Done::default()),
    }
}
