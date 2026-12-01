//! `thread:<endpoint>/<message>`: one thread as rho-gui reads it, the
//! draft at the top and the mail under it, newest first.
//!
//! The thread's items are its draft, first, and its messages, each read
//! whole (`window.Screen`'s `Read` surface, [`rho_gui_reading`]): a thread
//! with messages opens with the focus on its newest, message 1, and one
//! with none, fresh, in the draft in `INS`. On the draft `NOR`'s keys are
//! the draft's own Helix keys, as in rho-gui's one editor, but for those
//! that leave it and `enter`, which sends as while writing (`shift-enter`
//! writes a new line): `j` off its last line steps onto the newest
//! message, `G` onto the oldest, and `ctrl-d` and `ctrl-u` move the mail
//! beneath it without leaving it. On a
//! message, `j` and `k` step to the next and back, through a message taller
//! than the window first, and `k` from the newest back onto the draft; `h`
//! and `l` step its strip of columns sideways; `y` copies it and `>` quotes
//! it into the draft; `/` searches every message. `enter` steps into it
//! for a read-only Helix point, motions, selection, `y` and `>` that stay
//! in it, and `escape` steps back out onto it. `i`, `a`, `r`, `A`, `I`, `o`
//! or `O` write in the draft (`INS`), where `enter` (or `ctrl-enter`)
//! sends, `shift-enter` writes a new line and `escape` gives the keys
//! back.
//!
//! On a `🔒` thread, `enter` on an entry pulls it into the draft instead,
//! and sending replaces it where it was; sent empty, it deletes the entry,
//! which `space u` brings back. `cancel edit` leaves the entry as it was.
//! The entry being edited is kept with the draft, through a restart.
//!
//! `f` on a message labels every target in view, as rho-browser's hints
//! do: links, which open as pages, folded quotes and an agent's `+2
//! earlier`, which unfold or fold again, the `↳ name · 2 messages` line
//! under a message its one tangent starts at, which opens the tangent
//! (as `fork thread` on that message does), and the controls of an `html`
//! block, which runs as an island. Typing a label picks its target; a field
//! picked takes the keys in `MOCK` until `escape`, as a click into the field
//! does.
//!
//! An `html` block runs as an island (`chat.Mock`) only while the thread
//! is in view: leaving the thread ends its script, and coming back starts
//! it again from its source. An island in a message an agent of the
//! thread wrote to the user talks back to that agent (`rho.send`); any
//! other is read-only.
//!
//! A message too tall for the thread's visible height reads in columns
//! (`chat.a long message reads as a strip of columns`): its words box is a
//! rho strip, declared once in `chat.css`, and Blitz lays each message out
//! as one column, two balanced or a strip that scrolls sideways a column at
//! a time.
//!
//! Each message is a component of its own whose props are what it shows,
//! and which follows whether the focus is on it, so a move draws the two
//! messages it changes and no other. Only the messages near the view are
//! in the page ([`listing`]); a key that reaches another has it drawn
//! first.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::{dioxus_vdom, *};
use jiff::Zoned;
use lefts::Lefts;
use rho_agent_hosts::hosts::Reach;
use rho_agent_types::{Address, AgentId, EndpointId, MessageVersion};
use rho_agents_client::AgentMap;
use rho_chat::draft::{Draft, DraftImage, LocalDraft, Unsent, UnsentState};
use rho_chat::mailbox::{Mailbox, Written};
use rho_chat::main_pushes::{MainPushes, Mark};
use rho_chat::outbox::{Outgoing, OutgoingId};
use rho_chat::protocol::MockEvent;
use rho_chat::{ThreadId, UnsentId};
use rho_dealer::facts::Seen;
use rho_dealer::rank::CardKind;
use rho_dealer::when::day_said;
use rho_dealer::{Addressed as _, Marks};
use rho_gui_content::{
    Attached, Fences, HtmlBlock, Images, Island, IslandHandle, IslandKey, MockCause, MockPayload,
    PICK, PagePick, Part, TargetAction, island_key, render_message, use_island, use_picker,
};
use rho_gui_editor::{Editor, Height, Ink, NormalKey, Options, TextEditor, use_editor};
use rho_gui_frame::{
    Behaviour, CardHere, Command, Dealt, Frame, Heading, Keyed, Mode, Newest, Prompt, ScreenProps,
    SearchPoint, Windowed, use_frame, use_here, use_list_window, use_screen, use_shown_memo,
};
use rho_gui_reading::{Focus, Left, Quote, Reader, SearchEnd, use_reader};
use rho_ledger::attention::{Said, Write};
use rho_local::{EntryId, LocalThreadId};

use crate::key::ThreadKey;
use crate::labels::{self, TAG_THREAD, UNTAG_THREAD};
use crate::start::{self, Plan};
use crate::view::{self, Messages, Shown, Standing, Tangent};
use crate::{deliver, local, use_mailbox};

pub(crate) mod commands;
pub(crate) mod flashes;
pub(crate) mod lefts;
mod listing;

use commands::{
    CANCEL_EDIT, DROP_IMAGES, FORK_THREAD, QUOTE_MESSAGE, SEND_MESSAGE, WRITE_REPLY_AGAIN,
};

/// How long the reader rests in a thread before where it is is kept
/// across a restart ([`lefts`]).
const SETTLE: Duration = Duration::from_secs(1);

/// How long a reply reads as sent before it turns quiet, while the host
/// does not have it yet (`design.slow send`).
const SLOW_SEND: Duration = Duration::from_secs(2);

/// The unsent threads open on a screen, each with the editor its words are
/// written in, and the host threads an unsent thread became while the user
/// was writing in it: each opens writing, its draft what was written after
/// the send, so the keys typed on go on into it (`chat.flow Start a
/// thread`).
///
/// A key reaches the mailbox a frame after the editor ([`write_back`]),
/// and the host may take a start in between, its screen going with the
/// words typed after the send: the mail writes every open one back before
/// it acts on what it hears ([`Writing::write_back`]).
#[derive(Clone, Copy)]
pub(crate) struct Writing {
    carried: CopyValue<HashSet<ThreadId>>,
    /// Each with the screen's scope, which its editor belongs to.
    open: CopyValue<HashMap<UnsentId, (ScopeId, TextEditor)>>,
}

impl Default for Writing {
    fn default() -> Self {
        // The window's: the mail's tasks read it, outside any screen.
        Self {
            carried: CopyValue::new_in_scope(HashSet::new(), ScopeId::ROOT),
            open: CopyValue::new_in_scope(HashMap::new(), ScopeId::ROOT),
        }
    }
}

impl Writing {
    /// The chat system's, which it publishes as it is made.
    pub(crate) fn of(frame: Frame) -> Self {
        frame
            .published()
            .expect("the chat system publishes the writing when it is made")
    }

    pub(crate) fn carry(mut self, thread: ThreadId) {
        self.carried.write().insert(thread);
    }

    fn take(mut self, thread: ThreadId) -> bool {
        self.carried.write().remove(&thread)
    }

    /// `unsent` is open on the screen this is called from, written in
    /// `editor`, until [`Self::closed`].
    pub(crate) fn opened(self, unsent: UnsentId, editor: TextEditor) {
        let mut open = self.open;
        let scope = dioxus_vdom::current_scope_id();
        open.write().insert(unsent, (scope, editor));
    }

    pub(crate) fn closed(self, unsent: UnsentId) {
        let mut open = self.open;
        open.write().remove(&unsent);
    }

    /// Writes back what was typed after the send in every sent unsent
    /// thread open on a screen: before the mail acts on a host's answer,
    /// which may make it a host's thread, or bring the words sent back
    /// into its Draft. One still being written waits on no answer.
    pub(crate) fn write_back(self, mailbox: Signal<Mailbox>) {
        let sent: Vec<_> = (self.open.peek().iter())
            .filter(|(unsent, _)| {
                (mailbox.peek().unsent(**unsent))
                    .is_some_and(|unsent| matches!(unsent.state, UnsentState::Sending(_)))
            })
            .map(|(unsent, open)| (*unsent, *open))
            .collect();
        let runtime = dioxus_vdom::Runtime::current();
        for (unsent, (scope, editor)) in sent {
            runtime.in_scope(scope, || {
                write_back(editor, mailbox, ThreadKey::Unsent(unsent))
            });
        }
    }
}

/// How far a thread read when the user last had it in view, and whether
/// they still do.
#[derive(Clone, Copy)]
struct Viewed {
    through: u64,
    shown: bool,
}

/// What a thread's Draft holds, as the mailbox keeps it for its zone.
pub(crate) fn draft_of(mailbox: &Mailbox, key: ThreadKey) -> Draft {
    match key {
        ThreadKey::Remote(thread) => mailbox.draft(thread).clone(),
        ThreadKey::Unsent(id) => mailbox
            .unsent(id)
            .map(|unsent| unsent.writing().clone())
            .unwrap_or_default(),
        ThreadKey::Local(thread) => mailbox.local_draft(thread).draft.clone(),
    }
}

/// Writes the Draft back; a `🔒` thread's keeps the entry it edits.
fn set_draft_of(mailbox: &mut Mailbox, key: ThreadKey, draft: Draft) {
    match key {
        ThreadKey::Remote(thread) => mailbox.set_draft(thread, draft),
        ThreadKey::Unsent(id) => mailbox.set_unsent_draft(id, draft),
        ThreadKey::Local(thread) => {
            let editing = mailbox.local_draft(thread).editing;
            mailbox.set_local_draft(thread, LocalDraft { draft, editing });
        }
    }
}

/// Writes the Draft as the editor holds it back to the mailbox, with the
/// images pasted beside its words, and returns it. A key lands in the
/// editor at once and reaches the mailbox only once the effect that
/// follows the editor has run, a frame later: whatever acts on the Draft
/// as a key lands, such as `enter` straight after the words, writes it
/// back first rather than reading the mailbox's copy.
fn write_back(editor: TextEditor, mut mailbox: Signal<Mailbox>, which: ThreadKey) -> Draft {
    let (text, pasted) = (editor.text(), editor.pasted());
    let kept = draft_of(&mailbox.peek(), which);
    let draft = Draft {
        text,
        pasted,
        images: kept.images.clone(),
    };
    if kept != draft {
        set_draft_of(&mut mailbox.write(), which, draft.clone());
    }
    draft
}

/// What closing `key`'s screen leaves: an unsent thread with nothing
/// written in it but the labels it was opened with goes; a `🔒` one never
/// sent keeps what was written in it as its first entry, which these
/// writes say, and one with nothing written in it was never anything.
pub(crate) fn closed(mailbox: &mut Mailbox, marks: &Marks, key: ThreadKey) -> Vec<Write> {
    match key {
        ThreadKey::Remote(_) => Vec::new(),
        ThreadKey::Unsent(unsent) => {
            if mailbox.unsent(unsent).is_some_and(Unsent::is_empty) {
                mailbox.discard_unsent(unsent);
            }
            Vec::new()
        }
        ThreadKey::Local(thread) => {
            if rho_local::thread(marks, thread).is_some() {
                return Vec::new();
            }
            let text = mailbox.local_draft(thread).draft.text.trim().to_owned();
            mailbox.set_local_draft(thread, LocalDraft::default());
            rho_local::send(marks, thread, None, text)
        }
    }
}

/// An unsent thread's screen as it reads: its name, and once it is sent,
/// its words on their way as its one message.
fn unsent_opened(unsent: &Unsent) -> view::Opened {
    let shown = match unsent.state {
        UnsentState::Writing => Messages::default(),
        UnsentState::Sending(_) => Messages::new(vec![Rc::from([Rc::new(Shown {
            key: "sending".to_owned(),
            id: None,
            voice: None,
            from: Address::User,
            at: unsent.at,
            text: unsent.draft.text.clone(),
            version: 0,
            rows: view::text_rows(&unsent.draft.text),
            images: Vec::new(),
            pasted: Vec::new(),
            standing: Standing::Sending,
            flash: None,
            tangent: None,
        })])]),
    };
    (crate::unsent_title(unsent), shown, 0)
}

/// One thread's screen, whichever zone it is in ([`ThreadKey`]): a host's
/// thread, an unsent one, or a `🔒` local one.
#[allow(non_snake_case)]
pub fn Thread(ScreenProps { address }: ScreenProps) -> Element {
    let which =
        ThreadKey::from_address(&address).expect("the system opens only thread addresses here");
    let id = which.remote();
    let mailbox = use_mailbox();
    // What the agents system calls each agent; a window without that
    // system names them by their codes, as for a host not attached.
    let frame = use_frame();
    let agents = use_hook(move || frame.published::<Signal<AgentMap>>());
    // The agents whose earlier flashes are shown in their places.
    let open_flashes = use_signal(HashSet::<AgentId>::new);
    // What the thread is drawn from: the newest record under it, and the
    // user's own words on their way. Every mail event, from any host and
    // for any thread, reads only this; the thread is drawn again once it
    // moves. Hidden, it waits too.
    let drawn_from = use_shown_memo(move || {
        let mailbox = mailbox.read();
        let Some(id) = id else {
            return (None, Vec::new());
        };
        let touched = mailbox.chat(id.host).map(|chat| chat.touched(id.message));
        let local: Vec<Outgoing> = (mailbox.local_in(id).into_iter())
            .map(|(_, outgoing)| outgoing.clone())
            .collect();
        (touched, local)
    });
    // The window serves the images messages attach; a window without
    // them shows each image as the link it is.
    let images = use_hook(try_consume_context::<Images>);
    // Hidden, the thread is not drawn again as its mail comes: it is, once
    // it is in view.
    // Kept as the host's log grows: mail coming in makes again only the
    // messages it touched.
    let thread_view = use_hook(|| Rc::new(RefCell::new(view::ThreadView::default())));
    // A long thread opens with its newest mail and reads the older a read
    // at a time, each in a poll of its own, so opening it holds no frame.
    let mut older = use_signal(|| 0_u64);
    let reading = thread_view.clone();
    let opened = use_shown_memo(move || {
        let id = match which {
            ThreadKey::Remote(id) => id,
            ThreadKey::Unsent(unsent) => return mailbox.read().unsent(unsent).map(unsent_opened),
            ThreadKey::Local(thread) => {
                let attention = frame.attention();
                let attention = attention.read();
                let thread = rho_local::thread(&attention.marks, thread);
                let about = (thread.as_ref())
                    .and_then(|thread| thread.about.as_ref())
                    .map(|about| local::about(&mailbox.read(), &attention.marks, about));
                return Some((
                    local::name(thread.as_ref()).to_owned(),
                    local::messages(&attention.marks, thread.as_ref(), about),
                    0,
                ));
            }
        };
        drawn_from.read();
        older.read();
        let mailbox = mailbox.peek();
        // A message made again serves the images it attaches, and those
        // pasted with its words.
        let offer = |mail: &rho_agent_types::Message| {
            if let Some(images) = &images {
                let pasted = view::pasted(id.host, mail);
                for (image, data) in view::attached(id.host, mail).chain(pasted) {
                    images.offer(&image, data);
                }
            }
        };
        let mut thread_view = thread_view.borrow_mut();
        let open = open_flashes.read();
        match agents {
            Some(agents) => {
                let agents = agents.read();
                let participants = |host, agent| {
                    agents
                        .participant(host, agent)
                        .map(|participant| (participant.code, participant.label))
                };
                thread_view.read(&mailbox, id, &participants, &open, offer)
            }
            None => thread_view.read(&mailbox, id, &|_, _| None, &open, offer),
        }
    });
    use_effect(move || {
        opened.read();
        if reading.borrow().reading() {
            let next = frame
                .runtime()
                .spawn(async { tokio::time::sleep(std::time::Duration::ZERO).await });
            spawn(async move {
                let _ = next.await;
                *older.write() += 1;
            });
        }
    });
    // Its labels, beside its name: a host's thread's, or a `🔒` one's
    // sealed tags. Hidden, they wait.
    let tagged = use_shown_memo(move || match which {
        ThreadKey::Remote(id) => view::shown_labels(&mailbox.read(), id),
        ThreadKey::Unsent(_) => None,
        ThreadKey::Local(thread) => {
            let attention = frame.attention();
            let tags = rho_local::thread(&attention.read().marks, thread)?.tags;
            (!tags.is_empty()).then(|| {
                tags.iter()
                    .map(|tag| format!(":{tag}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        }
    });
    // What the page is marked with, beside its name.
    // Drawn again each minute, so a snooze's marker goes when it ends;
    // read at the time of drawing, so an unsnooze, which ends it now,
    // takes it off at once.
    let minute = rho_gui_frame::use_minute(frame);
    // Each thing a marker says, read apart: a rank reads the hand for
    // this thread's card, mail reads what its work is doing, and neither
    // reads the other's. Hidden, they wait.
    let address = which.address();
    let card = use_shown_memo({
        let address = address.clone();
        move || {
            let dealt = frame.published::<Dealt>()?;
            let hand = dealt.0.read();
            hand.cards
                .iter()
                .find(|card| *card.address() == address)
                .map(|card| card.kind())
        }
    });
    // Whether a skip holds the thread out of the deal: the deal says, as a
    // skip holds only while the thread says what was skipped.
    let skipped = use_shown_memo({
        let address = address.clone();
        move || {
            frame
                .published::<Dealt>()
                .is_some_and(|dealt| dealt.0.read().skipped.contains(&address))
        }
    });
    let pushes = use_shown_memo(move || {
        minute.read();
        let (pushes, map) = frame
            .published::<Signal<MainPushes>>()
            .zip(frame.published::<Signal<AgentMap>>())?;
        let targets = pushes.read().of_thread(&map.read(), &mailbox.read(), id?);
        rho_chat::main_pushes::mark(&targets, rho_agent_types::UnixMs::now())
    });
    let work = use_shown_memo(move || {
        let mailbox = mailbox.read();
        let id = id?;
        mailbox
            .chat(id.host)?
            .work(id.message)
            .map(|work| work.words())
    });
    // The `🔒` entry pulled into the Draft, which sending replaces: the
    // mailbox keeps it with the Draft, through a restart.
    let editing = use_memo(move || match which {
        ThreadKey::Local(thread) => mailbox.read().local_draft(thread).editing,
        _ => None,
    });
    let markers = use_shown_memo({
        let address = address.clone();
        move || {
            minute.read();
            let attention = frame.attention();
            let attention = attention.read();
            let mut markers = markers(
                attention.marks.get(&address).facts(),
                card(),
                skipped(),
                pushes(),
                work(),
                &Zoned::now(),
            );
            let zone = match which {
                ThreadKey::Unsent(unsent) => Some(
                    (mailbox.read().unsent(unsent))
                        .map_or(UnsentState::Writing, |unsent| unsent.state)
                        .word(),
                ),
                ThreadKey::Local(_) if editing().is_some() => Some("editing"),
                _ => None,
            };
            if let Some(zone) = zone {
                markers.insert(0, (zone.to_owned(), "quiet"));
            }
            // A start its host refused says so, and why, until it is sent
            // again.
            if let ThreadKey::Unsent(unsent) = which
                && let Some(reason) = mailbox
                    .read()
                    .unsent(unsent)
                    .and_then(|u| u.refused.clone())
            {
                let failed = format!("failed · {}", rho_agent_types::one_line(&reason));
                markers.insert(1, (failed, "attention"));
            }
            markers
        }
    });
    // The draft, as the mailbox keeps it; every change is written back.
    let editor =
        use_editor(move || Options::new(draft_of(&mailbox.peek(), which).text, Height::Content));
    // Since the mail was scrolled from its top, sticking the draft there,
    // an agent wrote, which the user has not seen yet.
    let mut news = use_signal(|| false);
    // A thread opens with the point after the draft's last letter, what
    // was pasted into it still pasted.
    use_hook(move || {
        let draft = draft_of(&mailbox.peek(), which);
        let (mut editor, end) = (editor, draft.text.len());
        editor.set_pasted(draft.pasted);
        editor.select(end, end);
    });
    // The editor holds the words; the images pasted with them are the
    // draft's alone.
    use_effect(move || {
        write_back(editor, mailbox, which);
    });
    // An image pasted where the words are goes with them; a `🔒` thread
    // keeps words alone.
    use_hook(move || {
        let mut editor = editor;
        editor.attach_with(move |image| {
            if which.is_local() {
                return frame.echo("a 🔒 thread keeps words, not images");
            }
            let mut mailbox = mailbox;
            let mut draft = write_back(editor, mailbox, which);
            if let Some(refused) = refuses_image(draft.images.len(), image.bytes.len()) {
                return frame.echo(refused);
            }
            let data = image.bytes.into();
            draft
                .images
                .push(DraftImage::new(image.mime.to_owned(), data));
            set_draft_of(&mut mailbox.write(), which, draft);
        });
    });
    // `drop images`: the draft's words stay, its images go.
    let drop_images = move || {
        let mut mailbox = mailbox;
        let mut draft = write_back(editor, mailbox, which);
        let count = std::mem::take(&mut draft.images).len();
        set_draft_of(&mut mailbox.write(), which, draft);
        frame.echo(match count {
            1 => "dropped the image".to_owned(),
            count => format!("dropped {count} images"),
        });
    };
    // The images the draft holds, each served from its bytes.
    let server = use_hook(try_consume_context::<Images>);
    let attached = use_memo(move || {
        let pasted = draft_of(&mailbox.read(), which).images;
        let shown: Vec<Attached> = (pasted.iter())
            .map(|image| draft_image(server.as_ref(), image))
            .collect();
        shown
    });
    let here = use_here();
    let mode = here.mode;
    // The `:tokens` that act, coloured as they are known or not, and what
    // the one at the caret completes to while writing; none in a `🔒`
    // thread. `escape` out of `INS` takes the completion away with it.
    use_effect(move || {
        let (text, pasted) = (editor.text(), editor.pasted());
        let writing = mode() == Mode::Insert;
        let Some(catalog) = start::catalog(&mailbox.peek(), which) else {
            return;
        };
        let mut editor = editor;
        let tokens = rho_tokens::scan(&text, &pasted);
        let marks: Vec<_> = rho_tokens::classify(&tokens, &catalog)
            .into_iter()
            .map(|(range, class)| {
                let ink = match class {
                    rho_tokens::Class::Known => Ink::Marked,
                    rho_tokens::Class::Unknown | rho_tokens::Class::Conflict => Ink::Attention,
                };
                (range, ink)
            })
            .collect();
        editor.set_line_spans(rho_gui_editor::line_spans(&text, &marks));
        let ghost = rho_tokens::completion(&text, editor.caret(), &pasted, &catalog)
            .filter(|_| writing)
            .and_then(|completion| completion.ghost(&text).map(str::to_owned));
        editor.set_ghost(ghost);
    });
    // The words a fresh thread's send held on for their unknown tokens:
    // sent again as they are, the tokens are words; changed, they hold
    // again.
    let held = use_signal(|| None::<String>);
    // A sent unsent thread's Draft is what is written after it; refused,
    // its words come back into it: the editor shows whichever it holds.
    let unsent_state = use_memo(move || match which {
        ThreadKey::Unsent(id) => mailbox.read().unsent(id).map(|unsent| unsent.state),
        _ => None,
    });
    let mut was_state = use_hook(|| CopyValue::new(*unsent_state.peek()));
    use_effect(move || {
        let state = unsent_state();
        let was = std::mem::replace(&mut *was_state.write(), state);
        // Only a refusal puts words in the Draft: sent, the editor emptied
        // itself as it sent, and what is typed on after it, maybe before
        // this runs, is already the Draft's.
        if !(matches!(was, Some(UnsentState::Sending(_))) && state == Some(UnsentState::Writing)) {
            return;
        }
        let draft = draft_of(&mailbox.peek(), which);
        if draft.text != editor.text() {
            let mut editor = editor;
            editor.set_text(&draft.text);
            editor.set_pasted(draft.pasted);
            editor.select(draft.text.len(), draft.text.len());
        }
    });
    // `enter` while writing takes what the `:token` at the caret completes
    // to before it sends.
    use_hook(move || {
        let mut editor = editor;
        editor.complete_with(move || {
            let mut editor = editor;
            editor.accept_ghost()
        });
    });
    let islands = use_context_provider(|| Islands {
        focused: Signal::new(false),
        held: Signal::new(None),
    });
    let in_island = islands.focused;
    // Out of view the islands stop, so a mock's keys go with them.
    use_effect(move || {
        if !here.shown() {
            let (mut mode, mut held) = (mode, islands.held);
            if *mode.peek() == Mode::Mock {
                mode.set(Mode::Normal);
            }
            held.set(None);
        }
    });
    // `f` labels the targets in view, the islands' with the page's, to
    // pick by keys.
    let picker = use_picker();
    let mut scroller = use_signal(|| None::<Rc<MountedData>>);
    // `>`: the lines go in above the line the draft's caret is on, which
    // stays where it was in its text, beneath them.
    let reader = use_reader(Some(Callback::new(move |quote: Quote| {
        let mut editor = editor;
        let text = editor.text();
        let caret = editor.caret().min(text.len());
        let line = text[..caret].rfind('\n').map_or(0, |at| at + 1);
        editor.insert(line, &quote.text);
        let caret = caret + quote.text.len();
        editor.select(caret, caret);
        frame.echo(match quote.lines {
            1 => "quoted 1 line".to_owned(),
            lines => format!("quoted {lines} lines"),
        });
    })));
    use_context_provider(|| reader);
    let open_quotes = use_context_provider(|| OpenQuotes(Signal::new(HashSet::new()))).0;
    // A reply its host refused, written again in place where it stands
    // (`chat.flow Answer a message`): which, and the editor it is written
    // in, apart from the Draft, which it leaves as it is.
    let rewriting = use_editor(|| Options::new(String::new(), Height::Content));
    let rewrite = use_context_provider(|| Rewrite {
        reply: Signal::new(None),
        editor: rewriting,
    });
    // Writing, the point is not drawn among the messages.
    use_effect(move || reader.show(mode() != Mode::Insert));
    // A thread opened with nothing written in it yet is written in at
    // once, as `new thread` and `new local thread` open one, and so is the
    // thread an unsent one the user was writing in became.
    let writing = use_hook(move || Writing::of(frame));
    use_hook(move || {
        if let ThreadKey::Unsent(unsent) = which {
            writing.opened(unsent, editor);
        }
    });
    use_drop(move || {
        if let ThreadKey::Unsent(unsent) = which {
            writing.closed(unsent);
        }
    });
    use_hook(move || {
        let fresh = match which {
            ThreadKey::Remote(thread) => writing.take(thread),
            ThreadKey::Unsent(unsent) => {
                mailbox.peek().unsent(unsent).is_some_and(Unsent::is_empty)
            }
            ThreadKey::Local(thread) => {
                let attention = frame.attention();
                let attention = attention.peek();
                rho_local::thread(&attention.marks, thread).is_none()
            }
        };
        if fresh {
            let mut mode = mode;
            mode.set(Mode::Insert);
            editor.focus();
        }
    });
    // Left for another place with nothing written in it, an unsent thread
    // goes from the places, as closing it would.
    let mut was_shown = use_hook(|| CopyValue::new(false));
    use_effect(move || {
        let shown = here.shown();
        let left = *was_shown.peek() && !shown;
        was_shown.set(shown);
        if left
            && let ThreadKey::Unsent(id) = which
            && mailbox
                .peek()
                .unsent(id)
                .is_some_and(|unsent| unsent.state == UnsentState::Writing && unsent.is_empty())
        {
            frame.close_place(&id.address());
        }
    });
    // Closed, a thread may leave nothing behind ([`closed`]).
    use_drop(move || {
        let attention = frame.attention();
        let mut mailbox = mailbox;
        let writes = closed(&mut mailbox.write(), &attention.peek().marks, which);
        if !writes.is_empty() {
            frame.say(writes);
        }
    });
    // The message the focus is on or in, as an index into reading order;
    // `None` on the draft at the top, where a thread opens.
    let selected = move || {
        let key = reader.focused()?;
        let opened = opened.peek();
        opened.as_ref()?.1.iter().position(|shown| shown.key == key)
    };
    // The message the focus is on or in, and its words.
    let under = move || -> Option<(ThreadId, String)> {
        let at = selected()?;
        let opened = opened.peek();
        let shown = opened.as_ref()?.1.get(at)?;
        Some((shown.id?, rho_local::excerpt(shown.text.split_whitespace())))
    };
    // Whether a tangent starts at `message`.
    let has_tangent = move |message: ThreadId| {
        let opened = opened.peek();
        opened.as_ref().is_some_and(|(_, shown, _)| {
            (shown.iter()).any(|shown| shown.id == Some(message) && shown.tangent.is_some())
        })
    };
    // The `🔒` entry the focus is on or in, and its words.
    let on_entry = move || -> Option<(EntryId, String)> {
        if !which.is_local() {
            return None;
        }
        let at = selected()?;
        let opened = opened.peek();
        let shown = opened.as_ref()?.1.get(at)?;
        Some((local::entry(shown)?, shown.text.clone()))
    };
    // The refused reply the focus is on or in.
    let refused_under = move || -> Option<OutgoingId> {
        let at = selected()?;
        let opened = opened.peek();
        match opened.as_ref()?.1.get(at)?.standing {
            Standing::Refused { reply, .. } => Some(reply),
            _ => None,
        }
    };
    // Opened for a line `Places` found in one of its messages: the point
    // lands on that message. A line found in the draft opens the thread as
    // it was.
    use_effect(move || {
        let mut at = here.at;
        let Some(point) = at() else {
            return;
        };
        let SearchPoint::Message {
            message: address, ..
        } = point
        else {
            at.set(None);
            return;
        };
        let opened = opened.read();
        // The mail is still being read: once it is in.
        let Some((_, shown, _)) = opened.as_ref() else {
            return;
        };
        at.set(None);
        if let Some(shown) = shown.iter().find(|shown| {
            shown.id.is_some_and(|id| id.address() == address) || shown.key == address.to_string()
        }) {
            reader.to(shown.key.clone());
        }
    });
    // An agent's message lands below the draft while the draft is stuck:
    // it shows `↑ new` until the mail is scrolled back to the top
    // (`chat.new messages land below the draft`).
    // So does an agent's edit of a message: what it said moved.
    let mut newest = use_hook(|| CopyValue::new(None::<Latest>));
    // How far the column showed the thread while it was in view: not
    // while a pane beside it is, nor past mail that landed or changed
    // below a stuck draft (`agents.attached tools on a thread take its
    // verdicts`). Read in one effect with the news, so it never moves
    // past what the news holds back.
    let mut seen_through = use_signal(|| None::<u64>);
    use_effect(move || {
        let opened = opened.read();
        let Some((_, shown, through)) = opened.as_ref() else {
            return;
        };
        let now = Latest::of(shown, *through);
        let before = newest.replace(Some(now.clone()));
        let at_top = reader.at_top();
        if at_top {
            if *news.peek() {
                news.set(false);
            }
        } else if before.is_some_and(|before| now.is_news_since(&before, shown)) {
            news.set(true);
        }
        if here.shown() && !*news.peek() && *seen_through.peek() != Some(*through) {
            seen_through.set(Some(*through));
        }
    });
    // `chat.Thread.open`: brought back into view after news, the thread
    // opens at the draft; otherwise as the reader left it, even when its
    // screen went in between.
    let lefts = use_hook(move || frame.published::<Lefts>());
    // How often the reader scrolled, for where it is to be kept as it
    // settles.
    let mut scrolls = use_signal(|| 0_u64);
    let mut viewed = use_signal(|| None::<Viewed>);
    // Hidden, the page is not laid out and loses its scroll: where the
    // reader was as it hid, to be back there.
    let mut hid = use_hook(|| CopyValue::new(None::<Left>));
    use_effect(move || {
        let shown = here.shown();
        let Some(through) = opened.read().as_ref().map(|(_, _, through)| *through) else {
            return;
        };
        let before = *viewed.peek();
        if !shown {
            if let Some(before) = before.filter(|before| before.shown) {
                let left = reader.left();
                if let Some(lefts) = lefts {
                    lefts.keep(frame, which, before.through, left.clone());
                }
                hid.set(Some(left));
                viewed.set(Some(Viewed {
                    shown: false,
                    ..before
                }));
            }
            return;
        }
        viewed.set(Some(Viewed {
            through,
            shown: true,
        }));
        // A line to land on comes first.
        if here.at.peek().is_some() {
            return;
        }
        let left = || lefts.and_then(|lefts| lefts.get(which));
        // A thread with messages opens on its newest, message 1, so `f`,
        // `h`, `l`, `y`, `>` and `enter` act on the first key; one with
        // none opens on its draft.
        match before {
            None => match left() {
                Some((seen, left)) if seen == through => reader.back(left),
                _ => reader.first(),
            },
            // Brought back into view after news, from a deal or Places,
            // it opens on the newest: as the page reads it, or as the hand
            // knows of it before the page, hidden, has read it.
            Some(before)
                if !before.shown
                    && (before.through != through || frame.unseen(&which.address())) =>
            {
                hid.set(None);
                reader.leave();
                reader.first();
            }
            Some(before) if !before.shown => {
                if let Some(left) = hid.write().take() {
                    reader.back(left);
                }
            }
            Some(_) => {}
        }
    });
    // Mail that lands or grows above the window, scrolled, leaves the
    // window on what it showed (`chat.new messages land below the
    // draft`).
    use_effect(move || {
        opened.read();
        let shown = viewed.peek().is_some_and(|viewed| viewed.shown);
        if shown && !reader.at_top() {
            reader.hold();
        }
    });
    // In view, where the reader is is kept as it settles, a moment after
    // its focus or scroll last moved, so a restart finds it there too.
    use_effect(move || {
        let (_, scrolled) = (reader.focus(), scrolls());
        let Some(lefts) = lefts else {
            return;
        };
        let settle = frame
            .runtime()
            .spawn(async { tokio::time::sleep(SETTLE).await });
        spawn(async move {
            let _ = settle.await;
            // Scrolled since, the later scroll keeps it.
            if *scrolls.peek() != scrolled {
                return;
            }
            if let Some(viewed) = viewed.peek().filter(|viewed| viewed.shown) {
                lefts.keep(frame, which, viewed.through, reader.left());
            }
        });
    });
    use_drop(move || {
        let (Some(lefts), Some(viewed)) = (lefts, *viewed.peek()) else {
            return;
        };
        // Hidden, the page lost its scroll: where it was as it hid.
        let left = match viewed.shown {
            true => Some(reader.left()),
            false => hid.peek().clone(),
        };
        if let Some(left) = left {
            lefts.keep(frame, which, viewed.through, left);
        }
    });
    // What a label picks in the thread's page (`f`, `chat.Thread` keys):
    // a link opens as a page; a folded quote opens whole, or folds again,
    // as an agent's earlier flashes do; a tangent line opens the tangent.
    let picked = use_callback(move |pick: PagePick| {
        let marked = match pick {
            PagePick::Link(link) => return rho_gui_frame::open_link(frame, &link),
            PagePick::Marked(marked) => marked,
        };
        let opened = opened.peek();
        let Some((_, shown, _)) = opened.as_ref() else {
            return;
        };
        if let Some(agent) = flashes::earlier_at(shown.iter(), &marked) {
            let mut open_flashes = open_flashes;
            let mut open = open_flashes.write();
            if !open.remove(&agent) {
                open.insert(agent);
            }
        } else if let Some(quote) = quote_picked(&marked) {
            let mut open_quotes = open_quotes;
            let mut open = open_quotes.write();
            if !open.remove(&quote) {
                open.insert(quote);
            }
        } else if let Some(tangent) = marked
            .strip_prefix(TANGENT_PICK)
            .and_then(|message| shown.iter().find(|shown| shown.key == message))
            .and_then(|shown| shown.tangent.as_ref())
        {
            frame.open(tangent.thread.address());
        }
    });
    // `enter` on a `🔒` entry: it is written again in the Draft, and
    // sending replaces it where it is.
    let pull = move |thread: LocalThreadId, entry: EntryId, text: String| {
        let (mut editor, mut mailbox, mut mode) = (editor, mailbox, mode);
        if editing.peek().is_none() && !editor.text().trim().is_empty() {
            return frame.echo("send or clear the draft first");
        }
        let draft = Draft {
            text: text.clone(),
            ..Draft::default()
        };
        mailbox.write().set_local_draft(
            thread,
            LocalDraft {
                draft,
                editing: Some(entry),
            },
        );
        editor.set_text(&text);
        editor.select(text.len(), text.len());
        reader.leave();
        mode.set(Mode::Insert);
        editor.focus();
    };
    // `cancel edit`: the entry stays as it was, and the Draft is empty
    // again, as it was before the entry was pulled into it.
    let cancel_edit = move |thread: LocalThreadId| {
        let (mut editor, mut mailbox) = (editor, mailbox);
        mailbox
            .write()
            .set_local_draft(thread, LocalDraft::default());
        editor.set_text("");
        frame.echo("edit cancelled");
    };
    // `enter` (or `ctrl-enter`) in the draft, or `send message`: the draft
    // goes, and the keys come back to the thread with the focus on the
    // draft. A `🔒` thread's words go into its sealed entries and nowhere
    // else; sent empty, the entry pulled into the Draft is deleted.
    let send = move || {
        let (mut mailbox, mut editor, mut mode) = (mailbox, editor, mode);
        let draft = write_back(editor, mailbox, which);
        let text = draft.text.trim().to_owned();
        let sent = match which {
            ThreadKey::Local(thread) => {
                let pulled = *editing.peek();
                if text.is_empty() && pulled.is_none() {
                    return;
                }
                let mut attention = frame.attention();
                let deleted = pulled.filter(|_| text.is_empty());
                let writes = rho_local::send(&attention.peek().marks, thread, pulled, text);
                let taken = frame.say(writes);
                mailbox
                    .write()
                    .set_local_draft(thread, LocalDraft::default());
                // Deleted, the entry comes back with `space u`, as a
                // verdict does; the echo names it by its words.
                if let Some(entry) = deleted
                    && !taken.is_empty()
                {
                    let words = rho_local::entry_words(&attention.peek().marks, entry);
                    let said = Said::deleted(which.address(), entry.address(), taken);
                    attention.write().said.push(said);
                    frame.echo(match words {
                        Some(words) => format!("deleted entry: {words}"),
                        None => "deleted entry".to_owned(),
                    });
                }
                true
            }
            // An image alone is something to send.
            _ if text.is_empty() && draft.images.is_empty() => return,
            _ => {
                let plan = {
                    let held = held.peek().as_deref() == Some(draft.text.as_str());
                    start::plan_of(&mailbox.peek(), which, &draft, held)
                };
                // The reply settles the thread through what the column
                // showed, never past news below a stuck draft.
                let through = seen_through.peek().unwrap_or_default();
                let delivery = match (which, plan) {
                    (_, None) => return,
                    (_, Some(Plan::Refuse(why))) => return frame.echo(why),
                    (_, Some(Plan::Unknown(why))) => {
                        let mut held = held;
                        held.set(Some(draft.text.clone()));
                        return frame.echo(why);
                    }
                    (
                        ThreadKey::Unsent(unsent),
                        Some(Plan::Start {
                            host,
                            labels,
                            directives,
                        }),
                    ) => mailbox
                        .write()
                        .start_thread(unsent, host, labels, directives, text),
                    (ThreadKey::Unsent(unsent), Some(Plan::Tangent { labels })) => {
                        mailbox.write().send_tangent(unsent, labels, text)
                    }
                    (ThreadKey::Remote(thread), Some(Plan::Reply { labels })) => {
                        mailbox.write().reply(
                            thread,
                            labels,
                            text,
                            Some(Seen::Topic(through)),
                            Written::Draft,
                        )
                    }
                    (
                        ThreadKey::Remote(thread),
                        Some(Plan::Retry {
                            failed,
                            labels,
                            directives,
                        }),
                    ) => mailbox.write().retry_start(
                        thread,
                        failed,
                        labels,
                        directives,
                        text,
                        Written::Draft,
                    ),
                    _ => return,
                };
                if let Some(delivery) = delivery {
                    deliver(frame, mailbox, delivery);
                }
                true
            }
        };
        if sent {
            editor.set_text("");
            reader.leave();
            // An unsent thread's Draft is its thread's next words now, and
            // a `🔒` thread's its next entry: writing on, the keys go on
            // into it, not to `NOR`'s commands.
            if matches!(which, ThreadKey::Remote(_)) {
                mode.set(Mode::Normal);
            }
        }
    };
    // `enter` on a reply its host refused, or `write reply again`: it is
    // written again where it stands, in `INS`, the Draft left as it is.
    let rewrite_start = move |reply: OutgoingId| {
        let Some(thread) = which.remote() else {
            return;
        };
        let Some(written) = mailbox.peek().refused(thread, reply) else {
            return;
        };
        let (mut editor, mut writing, mut mode) = (rewrite.editor, rewrite.reply, mode);
        editor.set_text(&written.text);
        editor.select(written.text.len(), written.text.len());
        writing.set(Some(reply));
        mode.set(Mode::Insert);
        editor.focus();
    };
    // `enter` (or `ctrl-enter`, or `send message`) while a refused reply is
    // written again: it goes again as it now reads, with its images, in
    // its place's stead; sent empty, it is dropped. Either way the Draft
    // stays as it was.
    let resend = move || {
        let (Some(reply), Some(thread)) = (rewrite.reply(), which.remote()) else {
            return;
        };
        let (mut mailbox, mut mode) = (mailbox, mode);
        let text = rewrite.editor.text().trim().to_owned();
        if text.is_empty() {
            mailbox.write().drop_refused(thread, reply);
            rewrite.end();
            mode.set(Mode::Normal);
            return frame.echo("dropped the reply");
        }
        let Some(mut written) = mailbox.peek().refused(thread, reply) else {
            rewrite.end();
            return;
        };
        written.text = rewrite.editor.text();
        written.pasted = rewrite.editor.pasted();
        let plan = start::plan_of(&mailbox.peek(), which, &written, false);
        let through = seen_through.peek().unwrap_or_default();
        let delivery = match plan {
            Some(Plan::Refuse(why) | Plan::Unknown(why)) => return frame.echo(why),
            Some(Plan::Reply { labels }) => mailbox.write().reply(
                thread,
                labels,
                text,
                Some(Seen::Topic(through)),
                Written::Refused(reply),
            ),
            Some(Plan::Retry {
                failed,
                labels,
                directives,
            }) => mailbox.write().retry_start(
                thread,
                failed,
                labels,
                directives,
                text,
                Written::Refused(reply),
            ),
            _ => return,
        };
        if let Some(delivery) = delivery {
            deliver(frame, mailbox, delivery);
        }
        rewrite.end();
        reader.leave();
        mode.set(Mode::Normal);
    };
    // Written again, a refused reply's keys: `enter` sends it again and
    // `shift-enter` writes a new line, in `INS` and `NOR`; `escape` in `NOR`
    // leaves it as it was; every other key is its own Helix keys.
    let rewrite_key = move |key: &KeyboardData, now: Mode| -> Keyed {
        let mut editor = rewrite.editor;
        if now == Mode::Insert {
            if draft_send(key).is_some() {
                resend();
                return Keyed::Handled;
            }
            if editor.type_ahead(key) {
                return Keyed::Handled;
            }
            return Keyed::Passed;
        }
        match normal_enter(key) {
            Some(NormalEnter::Send) => {
                resend();
                return Keyed::Handled;
            }
            Some(NormalEnter::NewLine) => {
                let caret = editor.caret();
                editor.insert(caret, "\n");
                editor.select(caret + 1, caret + 1);
                return Keyed::Handled;
            }
            None => {}
        }
        if key.key() == Key::Named(NamedKey::Escape) && !editor.waiting() {
            rewrite.end();
            frame.echo("edit cancelled");
            return Keyed::Handled;
        }
        editor_key(frame, editor, mode, key)
    };
    // `enter` while writing the draft: it is sent, unless a completion the
    // draft offers takes it; `shift-enter` writes a new line.
    let draft_enter = move |key: &KeyboardData| -> Option<Keyed> {
        let enter = draft_send(key)?;
        if enter == DraftSend::OrComplete && editor.complete() {
            return Some(Keyed::Handled);
        }
        send();
        Some(Keyed::Handled)
    };
    let thread_keys = move |key: &KeyboardData, now: Mode| -> Keyed {
        let (mut editor, mut mode) = (editor, mode);
        let ctrl = key.modifiers().contains(Modifiers::CONTROL);
        let alt = key.modifiers().contains(Modifiers::ALT);
        if rewrite.reply().is_some() {
            return rewrite_key(key, now);
        }
        if now == Mode::Insert {
            if let Some(keyed) = draft_enter(key) {
                return keyed;
            }
            // `tab` takes what the `:token` at the caret completes to, as
            // `enter` does, while it completes to more.
            if key.key() == Key::Named(NamedKey::Tab) && !ctrl && !alt && editor.accept_ghost() {
                return Keyed::Handled;
            }
            // Typed on straight after `i`, before the draft has the
            // keyboard.
            if editor.type_ahead(key) {
                return Keyed::Handled;
            }
            return Keyed::Passed;
        }
        if picker.key(key) {
            return Keyed::Handled;
        }
        let focus = reader.focus();
        let plain = !ctrl && !alt;
        match &focus {
            // On the draft, `NOR`'s keys are the draft's own Helix keys, as
            // in rho-gui's one editor, but for those that leave it: `j`
            // down off its last line onto the newest message, `G`, `gg`,
            // the scroll keys, which move the mail beneath it, and what the
            // editor does not take, such as the window's keys.
            Focus::Above => {
                if editor.waiting() {
                    return editor_key(frame, editor, mode, key);
                }
                // The key after the reader's `g`: `gg` goes to the draft's
                // first letter too, as rho-gui's did, and the mail to its
                // top.
                if reader.pending() {
                    if key.key() == Key::Character("g".into()) && plain {
                        editor.select(0, 0);
                    }
                    return reader.key(key);
                }
                // `/` or `?` searches the draft first, as rho-gui did.
                if let Key::Character(c) = key.key()
                    && (c == "/" || c == "?")
                    && plain
                {
                    search_draft_first(frame, editor, reader, c == "?");
                    return Keyed::Handled;
                }
                // `enter` sends, as while writing, and `shift-enter` writes
                // a new line at the caret, as there.
                match normal_enter(key) {
                    Some(NormalEnter::Send) => {
                        send();
                        return Keyed::Handled;
                    }
                    Some(NormalEnter::NewLine) => {
                        let caret = editor.caret();
                        editor.insert(caret, "\n");
                        editor.select(caret + 1, caret + 1);
                        return Keyed::Handled;
                    }
                    None => {}
                }
                let on_last_line = !editor.text()[editor.caret()..].contains('\n');
                if !leaves_draft(key, on_last_line) {
                    return editor_key(frame, editor, mode, key);
                }
                // Stepping off the draft, its selection goes, as a text's
                // does when the cursor leaves it; scrolling under it, it
                // stays.
                if !ctrl && key.key() != Key::Character("g".into()) {
                    let caret = editor.caret();
                    editor.select(caret, caret);
                }
                reader.key(key)
            }
            Focus::On(_) | Focus::In(_) => {
                // `enter` on a `🔒` entry writes it again in the Draft,
                // rather than stepping into it.
                if matches!(focus, Focus::On(_))
                    && plain
                    && !reader.pending()
                    && key.key() == Key::Named(NamedKey::Enter)
                    && let ThreadKey::Local(thread) = which
                    && let Some((entry, text)) = on_entry()
                {
                    pull(thread, entry, text);
                    return Keyed::Handled;
                }
                // `enter` on a reply its host refused writes it again in
                // place, rather than stepping into it.
                if matches!(focus, Focus::On(_))
                    && plain
                    && !reader.pending()
                    && key.key() == Key::Named(NamedKey::Enter)
                    && let Some(reply) = refused_under()
                {
                    rewrite_start(reply);
                    return Keyed::Handled;
                }
                // `f` on a message labels every target in view.
                if matches!(focus, Focus::On(_))
                    && key.key() == Key::Character("f".into())
                    && plain
                    && !reader.pending()
                    && let Some(view) = scroller.peek().clone()
                {
                    picker.start(view, picked);
                    return Keyed::Handled;
                }
                // The reader first: a key it waits on, such as the letter
                // after `f` inside a message, is its own even when it is
                // `i` or `a`.
                if reader.key(key) == Keyed::Handled {
                    return Keyed::Handled;
                }
                // From a message, the draft's writing keys write in the
                // draft (`chat.Draft` edit): `i`, `a` and `r` at its end,
                // `A`, `I`, `o` and `O` as on its last letter.
                let Key::Character(c) = key.key() else {
                    return Keyed::Passed;
                };
                if !plain || !matches!(c.as_str(), "i" | "a" | "r" | "A" | "I" | "o" | "O") {
                    return Keyed::Passed;
                }
                reader.leave();
                let end = editor.text().len();
                editor.select(end, end);
                if matches!(c.as_str(), "A" | "I" | "o" | "O") {
                    return editor_key(frame, editor, mode, key);
                }
                mode.set(Mode::Insert);
                editor.focus();
                Keyed::Handled
            }
        }
    };

    // In `MOCK` a mock's control takes every key the frame passes, as a
    // browser's would, and once the mock is gone or stopped they do nothing
    // until `escape` (`window.raw places share one dual-escape model`). In
    // `NOR` an island takes only the keys that act on what holds its focus
    // (`island_key`); every other key is the thread's, even while the
    // island's element has the window's focus after a click.
    let keys = move |key: &KeyboardData, now: Mode| -> Keyed {
        if now == Mode::Mock {
            return mock_key(*islands.held.peek());
        }
        if now == Mode::Normal && picker.key(key) {
            return Keyed::Handled;
        }
        if now == Mode::Normal && !reader.pending() {
            let held = *islands.held.peek();
            if let Some(Held::Live(island)) = held
                && let Some(action) = island_key(island.focused_now(), &key.key(), key.modifiers())
            {
                match action {
                    IslandKey::Press => island.press(),
                    IslandKey::Type => {
                        let mut mode = mode;
                        mode.set(Mode::Mock);
                        island.take_keys();
                    }
                    IslandKey::Leave => {
                        island.blur();
                        let mut held = islands.held;
                        held.set(None);
                    }
                }
                return Keyed::Handled;
            }
        }
        let keyed = thread_keys(key, now);
        if now == Mode::Normal && keyed == Keyed::Passed && *in_island.peek() {
            return Keyed::Handled;
        }
        keyed
    };
    use_screen(move || {
        Behaviour::new()
            .keys(keys)
            .busy(move || reader.busy())
            // An unsent thread is no card yet; a `🔒` one keeps what is
            // written in it before it is snoozed.
            .card(move || match which {
                ThreadKey::Remote(_) | ThreadKey::Local(_) => CardHere::Itself,
                ThreadKey::Unsent(_) => CardHere::None,
            })
            .keep(move || match which {
                ThreadKey::Local(thread) => {
                    let mut editor = editor;
                    if !editor.text().trim().is_empty() {
                        send();
                        editor.set_text("");
                    }
                    let attention = frame.attention();
                    let attention = attention.peek();
                    rho_local::thread(&attention.marks, thread).is_some()
                }
                _ => true,
            })
            .seen(move || seen_through().map(Seen::Topic))
            .commands(move || {
                let message = under();
                let mut commands = Vec::new();
                if !draft_of(&mailbox.peek(), which).images.is_empty() {
                    commands.push(Command::new(&DROP_IMAGES, move |_, _, _| drop_images()).here());
                }
                if message.is_some() {
                    commands.push(
                        Command::new(&QUOTE_MESSAGE, move |_, _, _| reader.quote())
                            .keys(">")
                            .here(),
                    );
                }
                match which {
                    // A message other than the one the thread opens with
                    // can open a tangent of its own.
                    ThreadKey::Remote(thread) => {
                        // On the Draft, a tangent forks under the newest
                        // message. One tangent to a message: on a message
                        // that has one, `fork thread` opens it.
                        let under = message.as_ref().map(|(message, _)| *message).or_else(|| {
                            let opened = opened.peek();
                            opened.as_ref()?.1.iter().find_map(|shown| shown.id)
                        });
                        if let Some(under) = under.filter(|message| *message != thread) {
                            let forked = has_tangent(under);
                            commands.push(
                                Command::new(&FORK_THREAD, move |frame, _, _| match forked {
                                    true => frame.open(under.address()),
                                    false => start::fork_remote(frame, mailbox, thread, under),
                                })
                                .here(),
                            );
                        }
                        // The newest refused reply, written again in place,
                        // the focus on it.
                        if let Some(reply) = mailbox.peek().refused_reply(thread)
                            && rewrite.reply().is_none()
                        {
                            commands.push(
                                Command::new(&WRITE_REPLY_AGAIN, move |_, _, _| {
                                    let key = (opened.peek().as_ref())
                                        .and_then(|(_, shown, _)| {
                                            shown.iter().find(|shown| {
                                                matches!(
                                                    shown.standing,
                                                    Standing::Refused { reply: at, .. } if at == reply
                                                )
                                            })
                                        })
                                        .map(|shown| shown.key.clone());
                                    if let Some(key) = key {
                                        reader.to(key);
                                    }
                                    rewrite_start(reply);
                                })
                                .here(),
                            );
                        }
                        if rewrite.reply().is_some() {
                            commands.push(
                                Command::new(&CANCEL_EDIT, move |frame, _, _| {
                                    rewrite.end();
                                    frame.echo("edit cancelled");
                                })
                                .here(),
                            );
                        }
                        commands.push(Command::new(&TAG_THREAD, move |frame, _, typed| {
                            labels::tag_remote(frame, mailbox, thread, typed, true)
                        }));
                        commands.push(Command::new(&UNTAG_THREAD, move |frame, _, typed| {
                            labels::tag_remote(frame, mailbox, thread, typed, false)
                        }));
                    }
                    ThreadKey::Local(thread) => {
                        let from = on_entry().map(|(entry, _)| entry);
                        commands.push(
                            Command::new(&FORK_THREAD, move |frame, _, _| {
                                start::fork_local(frame, thread, from)
                            })
                            .here(),
                        );
                        if editing.peek().is_some() {
                            commands.push(
                                Command::new(&CANCEL_EDIT, move |_, _, _| cancel_edit(thread))
                                    .here(),
                            );
                        }
                        commands.push(Command::new(&TAG_THREAD, move |frame, _, typed| {
                            labels::tag_local(frame, mailbox, thread, typed, true)
                        }));
                        commands.push(Command::new(&UNTAG_THREAD, move |frame, _, typed| {
                            labels::tag_local(frame, mailbox, thread, typed, false)
                        }));
                    }
                    ThreadKey::Unsent(_) => {}
                }
                if rewrite.reply().is_some() {
                    commands.push(
                        Command::new(&SEND_MESSAGE, move |_, _, _| resend())
                            .keys("enter")
                            .here(),
                    );
                } else if !draft_of(&mailbox.peek(), which).text.trim().is_empty()
                    || editing.peek().is_some()
                {
                    commands.push(
                        Command::new(&SEND_MESSAGE, move |_, _, _| send())
                            .keys("enter")
                            .here(),
                    );
                }
                commands
            })
            .point(move || under().map(|(message, _)| message.address()))
            .selecting(move || reader.extending())
    });

    // Only the messages near the view are in the page; the reader reaches
    // the rest through the model. The regions are kept, and follow what
    // changed.
    let regions = use_hook(|| Rc::new(RefCell::new(listing::Regions::default())));
    let items = use_memo({
        let regions = regions.clone();
        move || {
            let opened = opened.read();
            let empty = view::Messages::default();
            let shown = opened.as_ref().map_or(&empty, |(_, shown, _)| shown);
            let mut regions = regions.borrow_mut();
            regions.follow(shown);
            regions.items()
        }
    });
    let window = use_list_window(items, Newest::Top, frame.runtime());
    use_hook(|| {
        reader.list(Rc::new(listing::Listing {
            regions: regions.clone(),
            items,
            window,
        }))
    });
    // Whether the focus is off the mail, on the draft: a move of the
    // focus draws the thread again only when this changes.
    let off_the_mail = use_memo(move || reader.focused().is_none());
    // Read apart, so typing draws the thread again only when the draft
    // turns empty or stops being so, and scrolling only when the view's
    // height changes.
    let draft_empty = use_memo(move || editor.first_line().is_empty());
    let viewed = use_memo(move || window.viewed_height());
    // Its name, read apart: mail that moves only its messages draws the
    // window's items again, not the thread around them.
    let name = use_memo(move || opened.read().as_ref().map(|(name, _, _)| name.clone()));
    let Some(name) = name() else {
        let words = {
            let mailbox = mailbox.read();
            let host = which.remote().map(|id| {
                let reach = mailbox.host_of(id.host).and_then(|host| {
                    let hosts = frame.hosts();
                    let view = hosts.iter().find(|view| view.id == host)?;
                    Some(Reach::of(&view.status))
                });
                Missing {
                    host: mailbox.host_name(id.host),
                    reach,
                    caught_up: mailbox.caught_up(id.host),
                }
            });
            missing(mailbox.is_read(), host)
        };
        return rsx! {
            div { class: "chat-thread",
                div { class: "top-left", span { class: "quiet", "{words}" } }
            }
        };
    };
    // Under a prompt the keys are the prompt's, and the draft shows no
    // point, as rho-gui's unfocused editor did.
    let on_draft = (here.mode)() == Mode::Normal && off_the_mail() && !frame.is_asking();
    let stuck = !reader.at_top();
    // Writing in the draft, not in a refused reply written again.
    let typing = (here.mode)() == Mode::Insert && rewrite.reply.read().is_none();
    let tagged = tagged.read().clone();
    // An empty draft has no words for the user's bar to mark: its point
    // alone shows it, where the keys are on it.
    let empty = draft_empty();
    let draft_class = match (typing, on_draft) {
        (true, _) => "draft here",
        (false, true) => "draft here reading",
        (false, false) => "draft",
    };
    let draft_class = match empty {
        true => format!("{draft_class} empty"),
        false => draft_class.to_owned(),
    };
    // The visible height of the mail, under the canopy however tall the
    // draft makes it: a long message's columns are no taller (chat.css).
    let viewed = viewed().map(|height| format!("--viewed: {height}px;"));
    rsx! {
        style { {rho_gui_content::CSS} }
        // While the draft is written in, the point is there alone: the
        // message the focus was on shows no bar of its own.
        div { class: if typing { "chat-thread typing" } else { "chat-thread" },
            // The draft stays at the top while the mail scrolls below it;
            // scrolled, it is stuck there under one canopy with the
            // heading (`design.Draft`, stuck).
            div { class: if stuck { "canopy stuck" } else { "canopy" },
                div { class: "sheet",
                    Editor {
                        editor,
                        // In `NOR` it shows where the point is on the draft.
                        caret: typing || on_draft,
                        class: draft_class,
                    }
                    if !attached.read().is_empty() {
                        div { class: "attached",
                            for image in attached.read().iter() {
                                img { key: "{image.src}", src: "{image.src}" }
                            }
                        }
                    }
                    if stuck && news() {
                        div { class: "news", "↑ new" }
                    }
                }
            }
            Heading { title: name,
                if let Some(tagged) = tagged {
                    span { class: "quiet", "{tagged}" }
                }
                if which.is_local() {
                    span { class: "quiet", "{rho_local::SEALED}" }
                }
                for (marker, tone) in markers() {
                    span { class: "marker {tone}", "{marker}" }
                }
            }
            // The labels `f` shows over the page lie over its view, not in
            // what scrolls.
            div { class: "view",
                div {
                    class: "scroll",
                    style: viewed,
                    onmounted: move |event: MountedEvent| {
                        reader.scroller(event.data());
                        scroller.set(Some(event.data()));
                    },
                    onscroll: move |event: ScrollEvent| {
                        window.scrolled(event.scroll_top());
                        reader.scrolled(event.scroll_top());
                        *scrolls.write() += 1;
                    },
                    onresize: move |event: Event<ResizeData>| {
                        if let Ok(size) = event.get_content_box_size() {
                            window.viewed(size.height);
                        }
                    },
                    div { class: "sheet",
                        // Below the draft, the mail newest first, as rho-gui
                        // reads a thread.
                        div { class: "messages",
                            Windowed {
                                window,
                                // Peeked: a row is drawn again as its item's
                                // stamp says, so mail draws only the rows it
                                // changed.
                                item: move |at: usize| {
                                    let opened = opened.peek();
                                    let (_, shown, _) = opened.as_ref().expect("the window's items are the opened thread's");
                                    let message = shown.get(at).expect("an item is a message");
                                    // `at` is a row's own: a message that came
                                    // or went under it draws it again.
                                    let below = at.checked_sub(1).and_then(|older| shown.get(older));
                                    let apart = below.is_some_and(|below| back_to_back(message, below));
                                    rsx! {
                                        MessageView { shown: message.clone(), apart }
                                    }
                                },
                            }
                        }
                    }
                }
                for label in picker.page_labels() {
                    span {
                        class: "rho-island-label",
                        style: "left: {label.rect.x}px; top: {label.rect.y}px;",
                        b { "{label.typed}" }
                        "{label.rest}"
                    }
                }
            }
        }
    }
}

/// Where the host of a thread the mail does not hold stands.
struct Missing {
    /// What the user calls it.
    host: String,
    /// How it is reached, while it is attached.
    reach: Option<Reach>,
    /// Whether the copy holds its whole log ([`Mailbox::caught_up`]).
    caught_up: bool,
}

/// What a thread the mail does not hold says in its place
/// (`chat.Thread`, loading and error): the mail still being read, its host
/// being reached or its log read in (`connecting to lab…`), its host
/// unreachable, or no such thread on a host whose whole log is here.
fn missing(read: bool, host: Option<Missing>) -> String {
    if !read {
        return "reading the mail…".to_owned();
    }
    let Some(Missing {
        host,
        reach,
        caught_up,
    }) = host
    else {
        return "no such thread".to_owned();
    };
    match reach {
        None => "unavailable · its host is not attached".to_owned(),
        Some(Reach::Online) if caught_up => "no such thread".to_owned(),
        Some(Reach::Online | Reach::Connecting) => format!("connecting to {host}…"),
        Some(Reach::Away) => format!("unavailable · {host} away"),
        Some(Reach::NeedsYou) => format!("unavailable · {host} needs you"),
    }
}

/// What a key does as the draft is written, when it sends it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum DraftSend {
    /// `enter`: an open completion takes it first.
    OrComplete,
    /// `ctrl-enter`: sent whatever is open.
    Now,
}

/// Whether `key` sends the draft being written; `shift-enter`, as any key
/// with `alt` or `meta`, does not, and writes what it writes.
fn draft_send(key: &KeyboardData) -> Option<DraftSend> {
    if key.key() != Key::Named(NamedKey::Enter) {
        return None;
    }
    let modifiers = key.modifiers();
    if modifiers.intersects(Modifiers::SHIFT | Modifiers::ALT | Modifiers::META) {
        return None;
    }
    match modifiers.contains(Modifiers::CONTROL) {
        true => Some(DraftSend::Now),
        false => Some(DraftSend::OrComplete),
    }
}

/// What `enter` does in `NOR` on the draft.
#[derive(Clone, Copy, Debug, PartialEq)]
enum NormalEnter {
    /// `enter` or `ctrl-enter`: sent, as while writing.
    Send,
    /// `shift-enter`: a new line at the caret, as while writing.
    NewLine,
}

/// What a thread read newest, to tell what came since: the key of the
/// newest message, and how far the thread read (the newest version of a
/// message, [`view::Opened`]).
#[derive(Clone, Debug, PartialEq)]
struct Latest {
    key: Option<String>,
    through: u64,
}

impl Latest {
    fn of(shown: &Messages, through: u64) -> Self {
        Self {
            key: shown.last().map(|last| last.key.clone()),
            through,
        }
    }

    /// Whether someone other than the user wrote in `shown` since the
    /// thread read `before`: a message that landed newest, or a message
    /// written or edited past how far it read then.
    fn is_news_since(&self, before: &Latest, shown: &Messages) -> bool {
        let landed =
            self.key != before.key && shown.last().is_some_and(|last| last.from != Address::User);
        let edited = self.through > before.through
            && shown
                .iter()
                .any(|shown| shown.version > before.through && shown.from != Address::User);
        landed || edited
    }
}

/// What `key` does in `NOR` on the draft when it is an `enter`; `None`
/// for any other key, and for `alt-enter` and `meta-enter`, which are the
/// editor's.
fn normal_enter(key: &KeyboardData) -> Option<NormalEnter> {
    if key.key() != Key::Named(NamedKey::Enter) {
        return None;
    }
    if draft_send(key).is_some() {
        return Some(NormalEnter::Send);
    }
    let modifiers = key.modifiers();
    (modifiers.contains(Modifiers::SHIFT)
        && !modifiers.intersects(Modifiers::ALT | Modifiers::META))
    .then_some(NormalEnter::NewLine)
}

/// Whether `key` in `NOR` on the draft is the reader's, leaving the
/// draft's own keys: `j` (or down) only from its last line, `on_last_line`,
/// and `G`, `gg` and the scroll keys, which move the mail beneath it.
fn leaves_draft(key: &KeyboardData, on_last_line: bool) -> bool {
    let modifiers = key.modifiers();
    let (ctrl, alt) = (
        modifiers.contains(Modifiers::CONTROL),
        modifiers.contains(Modifiers::ALT),
    );
    match key.key() {
        Key::Character(c) if ctrl && !alt => {
            matches!(c.as_str(), "d" | "u" | "f" | "b" | "e" | "y")
        }
        Key::Character(c) if !ctrl && !alt => c == "G" || c == "g" || (c == "j" && on_last_line),
        Key::Named(NamedKey::ArrowDown) => on_last_line,
        _ => false,
    }
}

/// A key in `NOR` on the draft, for its own Helix keys: writing, or `s`
/// asking what to select.
fn editor_key(
    frame: Frame,
    mut editor: TextEditor,
    mut mode: Signal<Mode>,
    key: &KeyboardData,
) -> Keyed {
    match editor.normal_key(key) {
        NormalKey::Insert => {
            mode.set(Mode::Insert);
            editor.focus();
            Keyed::Handled
        }
        NormalKey::Handled => Keyed::Handled,
        NormalKey::Passed => Keyed::Passed,
        NormalKey::Select => {
            frame.ask(Prompt::select_within(move |text| {
                let mut editor = editor;
                editor.select_within(text)
            }));
            Keyed::Handled
        }
    }
}

/// `/` (or `?`, `backward`) from the draft, as rho-gui searched from it:
/// the draft first, the point staying on it, and the mail only when the
/// draft has no match; `n` and `N` then go on into the mail. Each line
/// typed searches again from where the draft's caret was as the search
/// began.
fn search_draft_first(frame: Frame, editor: TextEditor, reader: Reader, backward: bool) {
    let from = editor.caret();
    // Whether the draft answers `line`, its match selected when it does.
    let in_draft = move |line: &str| {
        let mut editor = editor;
        editor.select(from, from);
        !line.is_empty() && editor.search(line, backward).is_some()
    };
    let question = if backward { "rsearch:" } else { "search:" };
    frame.ask(
        Prompt::new(
            question,
            |_| Vec::new(),
            move |_, line, _| {
                reader.search(&line, backward);
                reader.end_search(match in_draft(&line) {
                    true => SearchEnd::Aside,
                    false => SearchEnd::OnMatch,
                });
            },
        )
        .on_typed(move |_, line| match in_draft(line) {
            true => reader.end_search(SearchEnd::Dropped),
            false => reader.search(line, backward),
        })
        .on_cancel(move |_| {
            let mut editor = editor;
            editor.select(from, from);
            reader.end_search(SearchEnd::Dropped);
        }),
    );
}

/// The thread's page markers, each once and in rho-gui's order: its one
/// active verdict ([`verdict`]), or `skipped · 14m`,
/// what is left of a skip that holds it out (`skipped`); what its card is an
/// exception for, a stop, in the attention colour; what its workset may do
/// on `main`: `ship-it · 28m` quietly while a lease holds, `main push
/// refused · 3m` in the attention colour after a refusal; and the page's
/// own, muted or not: what its work is doing, `working` or `stopped by
/// you`.
fn markers(
    facts: rho_dealer::facts::Facts<'_>,
    card: Option<CardKind>,
    skipped: bool,
    pushes: Option<Mark>,
    work: Option<&'static str>,
    now: &Zoned,
) -> Vec<(String, &'static str)> {
    let mut markers = Vec::new();
    if let Some(verdict) = verdict(facts, now) {
        markers.push((verdict, "quiet"));
    }
    if let Some(skip) = facts.skip().filter(|_| skipped) {
        let left = rho_dealer::focus::left(now.timestamp(), skip.until);
        markers.push((format!("skipped · {left}"), "quiet"));
    }
    if let Some(CardKind::Stop(word)) = card {
        markers.push((word.to_owned(), "attention"));
    }
    let now = now.timestamp();
    let at = |at: rho_agent_types::UnixMs| {
        jiff::Timestamp::from_millisecond(at.0 as i64).unwrap_or(jiff::Timestamp::MAX)
    };
    match pushes {
        Some(Mark::ShipIt { until }) => markers.push((
            format!("ship-it · {}", rho_dealer::focus::left(now, at(until))),
            "quiet",
        )),
        Some(Mark::Refused { at: refused }) => markers.push((
            format!(
                "main push refused · {}",
                rho_dealer::curve::age(at(refused), now)
            ),
            "attention",
        )),
        None => {}
    }
    // The page's own marker, muted or not: what its work is doing.
    let page = work.map(|words| (words.to_owned(), "quiet"));
    if let Some(page) = page
        && markers.iter().all(|(marker, _)| *marker != page.0)
    {
        markers.push(page);
    }
    markers
}

/// The verdict that holds the thread, as its title row says it quietly:
/// `muted`; `snoozed · 2h`, what is left of a snooze of what waited; or
/// `reminder · tomorrow 09:00`, when a snooze of a quiet thread deals it,
/// on the user's clock. A thread holds one verdict at a time, the last
/// said; nothing once a snooze is over.
fn verdict(facts: rho_dealer::facts::Facts<'_>, now: &Zoned) -> Option<String> {
    if facts.muted() {
        return Some("muted".to_owned());
    }
    let snooze = facts
        .snooze()
        .filter(|snooze| snooze.until > now.timestamp())?;
    Some(match facts.reminder() {
        Some(_) => {
            let at = snooze.until.to_zoned(now.time_zone().clone());
            format!("reminder · {}", day_said(&at, now))
        }
        None => format!(
            "snoozed · {}",
            rho_dealer::focus::left(now.timestamp(), snooze.until)
        ),
    })
}

/// Whether `message` and the one right `below` it are both an agent's:
/// set apart by more than a turn between the user and an agent, which
/// the user's bar already marks, so two of an agent's messages do not
/// read as one.
fn back_to_back(message: &Shown, below: &Shown) -> bool {
    matches!(message.from, Address::Agent(_)) && matches!(below.from, Address::Agent(_))
}

/// A message, with the lines under it; `apart`, it is set apart from the
/// agent's message below it ([`back_to_back`]).
#[component]
fn MessageView(shown: Rc<Shown>, apart: bool) -> Element {
    let reader = use_context::<Reader>();
    let here = use_here();
    let frame = use_frame();
    let mut slow = use_signal(|| false);
    let sending = shown.standing == Standing::Sending;
    let rewrite = use_context::<Rewrite>();
    let rewriting = rewrite.is(&shown.standing);
    let at = shown.at;
    use_hook(move || {
        if !sending {
            return;
        }
        let waited = Duration::from_millis(rho_agent_types::UnixMs::now().0.saturating_sub(at.0));
        let wait = SLOW_SEND.saturating_sub(waited);
        // Made on the runtime: a tokio timer needs one to exist.
        let sleep = frame
            .runtime()
            .spawn(async move { tokio::time::sleep(wait).await });
        spawn(async move {
            let _ = sleep.await;
            slow.set(true);
        });
    });
    let mut class = String::from("message");
    for (on, word) in [
        (shown.from == Address::User, " mine"),
        (
            matches!(shown.from, Address::System { .. } | Address::StartFailed),
            " system",
        ),
        (sending && slow(), " slow"),
        (shown.flash.is_some(), " flash"),
        (
            shown.flash.is_some_and(|flash| flash.earlier.is_some()),
            " folds",
        ),
    ] {
        if on {
            class.push_str(word);
        }
    }
    // The focus on it draws it again, and on another message not.
    let focused = use_memo({
        let key = shown.key.clone();
        move || reader.focused().as_deref() == Some(key.as_str())
    });
    if focused() {
        class.push_str(" focused");
    }
    let key = shown.key.clone();
    rsx! {
        div {
            class,
            onmounted: move |event: MountedEvent| reader.region(key.clone(), event.data()),
            // Its words drawn again, such as a quote opened: the point
            // and the matches go on the text as it is now. Grown above a
            // scrolled window, as an island reporting its height, it
            // leaves the window on what it showed (`chat.new messages
            // land below the draft`).
            onresize: move |_| {
                reader.redraw();
                if !reader.at_top() {
                    reader.hold();
                }
            },
            if let Some(voice) = &shown.voice {
                div { class: "voice", onmousedown: point_at(reader, here.mode, shown.key.clone()), "{voice}" }
            }
            if rewriting {
                // Written again in place, its words are an editor's, as the
                // Draft's are.
                Editor {
                    editor: rewrite.editor,
                    caret: true,
                    class: match (here.mode)() {
                        Mode::Insert => "draft here",
                        _ => "draft here reading",
                    },
                }
            } else {
                div { class: "words",
                    Words {
                        text: shown.text.clone(),
                        images: shown.images.clone(),
                        region: shown.key.clone(),
                        version: shown.version,
                        fences: fences(&shown.from),
                        talks: talks_back(&shown),
                    }
                }
            }
            if !shown.pasted.is_empty() {
                div { class: "pasted",
                    for image in shown.pasted.iter() {
                        img { key: "{image.src}", src: "{image.src}" }
                    }
                }
            }
            match &shown.standing {
                Standing::Logged | Standing::Sending => rsx! {},
                Standing::TakenBack => rsx! { div { class: "quiet", "· taken back" } },
                Standing::Refused { reason, .. } if rewriting => rsx! {
                    div { class: "quiet", "not sent · {reason} · enter sends it again, escape leaves it" }
                },
                Standing::Refused { reason, .. } => rsx! { div { class: "failed", "not sent · {reason}" } },
            }
        }
        if let Some(flashes::Flash { agent, earlier: Some(earlier) }) = shown.flash {
            flashes::EarlierLine { agent, earlier }
        }
        if let Some(tangent) = &shown.tangent {
            TangentLine { message: shown.key.clone(), tangent: tangent.clone() }
        }
        if apart {
            div { class: "apart" }
        }
    }
}

/// Why a draft holding `held` images takes no other of `bytes` bytes,
/// as its host would refuse the message (`MAX_INPUT_IMAGES`,
/// `MAX_IMAGE_BASE64_BYTES`): said as it is pasted, not after the send.
fn refuses_image(held: usize, bytes: usize) -> Option<String> {
    use rho_agent_types::{MAX_IMAGE_BASE64_BYTES, MAX_INPUT_IMAGES, base64_len};
    if held >= MAX_INPUT_IMAGES {
        return Some(format!(
            "image not attached: a message takes {MAX_INPUT_IMAGES} at most"
        ));
    }
    (base64_len(bytes) > MAX_IMAGE_BASE64_BYTES).then(|| {
        format!(
            "image not attached: larger than {} MiB",
            MAX_IMAGE_BASE64_BYTES / (1024 * 1024)
        )
    })
}

/// An image pasted into the draft, served from its bytes at a URL its
/// hash makes: the same image is fetched once however often it is drawn.
fn draft_image(images: Option<&Images>, image: &DraftImage) -> Attached {
    let hash: String = image
        .key()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let attached = Attached::new(String::new(), &format!("draft/{hash}"));
    if let Some(images) = images {
        images.offer(&attached, image.data());
    }
    attached
}

/// The quiet line under a message a tangent starts at, as rho-gui drew
/// it; picked by its label (`f`), it opens the tangent.
#[component]
fn TangentLine(message: String, tangent: Tangent) -> Element {
    let pick = format!("{TANGENT_PICK}{message}");
    let line = tangent_line(&tangent);
    rsx! {
        div { class: "tangent", "data-pick": pick, "{line}" }
    }
}

/// What the line under a message its tangent starts at reads:
/// `↳ name · 3 messages`, no time, as a message has no age.
fn tangent_line(tangent: &Tangent) -> String {
    let noun = if tangent.messages == 1 {
        "message"
    } else {
        "messages"
    };
    format!("↳ {} · {} {noun}", tangent.name, tangent.messages)
}

/// A message's words as the content renderer gives them: prose as HTML,
/// and each `html` block as an island of its own. Its own component, so
/// moving the cursor over the message does not render the words again.
#[component]
fn Words(
    text: String,
    images: Vec<Attached>,
    region: String,
    version: u64,
    fences: Fences,
    talks: Option<Origin>,
) -> Element {
    let parts = render_message(&text, &images, fences).parts;
    let OpenQuotes(open) = use_context::<OpenQuotes>();
    let point = point_at(use_context::<Reader>(), use_here().mode, region.clone());
    // Each part opens its quotes by their place in the whole message.
    let mut quotes = 0;
    let parts: Vec<Part> = parts
        .into_iter()
        .map(|part| match part {
            Part::Html(html) => {
                let (html, count) = open_quotes(&html, &region, quotes, |index| {
                    open.read().contains(&(region.clone(), index))
                });
                quotes += count;
                Part::Html(html)
            }
            island => island,
        })
        .collect();
    // A mock is its version's: an edit ends the one that ran and starts the
    // new words' afresh.
    rsx! {
        for (at, part) in parts.into_iter().enumerate() {
            match part {
                Part::Html(html) => rsx! {
                    div { key: "{version}/{at}", class: "part rho-message", onmousedown: point.clone(), dangerous_inner_html: html }
                },
                Part::Island(block) => rsx! { Mock { key: "{version}/{at}", block, talks, region: region.clone() } },
            }
        }
    }
}

/// The quotes the user opened, each by its message's key and its place
/// among that message's quotes (`rho-gui`'s `expanded.quotes`).
#[derive(Clone, Copy)]
struct OpenQuotes(Signal<HashSet<(String, usize)>>);

/// The element a folded quote and its whole form sit in
/// (`rho_gui_content`); the class `open` shows the whole quote.
const QUOTE: &str = "rho-quote";

/// What a folded quote is marked with to pick it by its label
/// ([`rho_gui_content::PICK`]), before its message's key and its place
/// among the message's quotes.
const QUOTE_PICK: &str = "quote-";

/// What a tangent line is marked with to pick it, before its message's
/// key.
const TANGENT_PICK: &str = "tangent-";

/// `html` of the message `region` with each quote opened that `is_open`
/// says, counting the quotes from `first`, and each marked to pick; and
/// how many quotes it has.
fn open_quotes(
    html: &str,
    region: &str,
    first: usize,
    is_open: impl Fn(usize) -> bool,
) -> (String, usize) {
    let folded = format!(r#"<div class="{QUOTE}">"#);
    let mut out = String::with_capacity(html.len());
    let mut count = 0;
    let mut rest = html;
    while let Some(at) = rest.find(&folded) {
        out.push_str(&rest[..at]);
        let index = first + count;
        let class = match is_open(index) {
            true => format!("{QUOTE} open"),
            false => QUOTE.to_owned(),
        };
        out.push_str(&format!(
            r#"<div class="{class}" {PICK}="{QUOTE_PICK}{region}-{index}">"#
        ));
        count += 1;
        rest = &rest[at + folded.len()..];
    }
    out.push_str(rest);
    (out, count)
}

/// The message's key and which of its quotes a quote's mark names.
fn quote_picked(marked: &str) -> Option<(String, usize)> {
    let (region, index) = marked.strip_prefix(QUOTE_PICK)?.rsplit_once('-')?;
    Some((region.to_owned(), index.parse().ok()?))
}

/// A press of the main button on a message's words steps into it, the
/// point on the letter under it, in `NOR`.
fn point_at(
    reader: Reader,
    mut mode: Signal<Mode>,
    region: String,
) -> impl FnMut(Event<MouseData>) + Clone {
    move |event: Event<MouseData>| {
        if event.trigger_button() != Some(dioxus_html::input_data::MouseButton::Primary) {
            return;
        }
        let at = event.client_coordinates();
        mode.set(Mode::Normal);
        reader.click(region.clone(), at.x as f32, at.y as f32);
    }
}

/// A reply its host refused, being written again in place: which, while
/// one is, and the editor it is written in, which its message shows in
/// place of its words.
#[derive(Clone, Copy)]
struct Rewrite {
    reply: Signal<Option<OutgoingId>>,
    editor: TextEditor,
}

impl Rewrite {
    /// The reply being written again, if one is.
    fn reply(self) -> Option<OutgoingId> {
        *self.reply.peek()
    }

    /// Whether `standing` is the reply being written again. Reading it
    /// subscribes, for a refused reply alone.
    fn is(self, standing: &Standing) -> bool {
        match standing {
            Standing::Refused { reply, .. } => *self.reply.read() == Some(*reply),
            _ => false,
        }
    }

    /// Writing again ends, the reply as it was.
    fn end(self) {
        let (mut reply, mut editor) = (self.reply, self.editor);
        reply.set(None);
        editor.set_text("");
    }
}

/// The thread's islands, as the keys see them.
#[derive(Clone, Copy)]
struct Islands {
    /// An island's element holds the window's focus.
    focused: Signal<bool>,
    /// The island the reader last pressed in: `enter` and `escape` in `NOR`
    /// act on what holds its focus (`island_key`), and in `MOCK` it takes
    /// the keys.
    held: Signal<Option<Held>>,
}

/// The island the reader last pressed in.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    Live(IslandHandle),
    /// It left the page while it held the keys: its message was edited,
    /// its flash went, or the thread left the view.
    Gone,
}

/// What a key in `MOCK` does: a live mock's control types it as a browser
/// would; a mock that is gone or stopped takes it and does nothing.
fn mock_key(held: Option<Held>) -> Keyed {
    match held {
        Some(Held::Live(island)) if island.stopped().is_none() => Keyed::Passed,
        _ => Keyed::Handled,
    }
}

/// Where a mock talks back to: the message it is in, at the version that
/// holds it, on the host that keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Origin {
    host: EndpointId,
    island: MessageVersion,
}

/// Where the mocks in `shown` talk back to: an agent's message the host
/// has. A message of the user's, of rho's or still on its way holds
/// read-only mocks (`chat.Mock`: islands in untrusted messages cannot
/// send back), and so does one taken back.
fn talks_back(shown: &Shown) -> Option<Origin> {
    let id = shown.id?;
    if !matches!(shown.from, Address::Agent(_)) || shown.standing != Standing::Logged {
        return None;
    }
    Some(Origin {
        host: id.host,
        island: MessageVersion {
            message: id.message,
            version: rho_agent_types::ChatSeq(shown.version),
        },
    })
}

/// Whether a message's `html` blocks run as mocks: only an agent's do. The
/// user's own, pasted from anywhere, and rho's show as code.
fn fences(from: &Address) -> Fences {
    match from {
        Address::Agent(_) => Fences::Islands,
        _ => Fences::Code,
    }
}

/// What a mock in `origin` sent, as the host takes it: the island names
/// nothing of where it goes, whatever its payload says.
fn mock_event(origin: Origin, payload: MockPayload, cause: MockCause) -> MockEvent {
    MockEvent {
        island: origin.island,
        payload,
        cause,
    }
}

/// Sends what a mock said to its host, which hands it to the agent that
/// wrote the mock. Nothing waits for it: an event that cannot go now is
/// echoed as not sent, as is a refusal, with the host's reason, such as
/// `mock: not sent · its agent is gone`.
fn talk_back(
    frame: Frame,
    mailbox: Signal<Mailbox>,
    origin: Origin,
    payload: MockPayload,
    cause: MockCause,
) {
    let answer = {
        let mailbox = mailbox.peek();
        mailbox
            .call(origin.host, mock_event(origin, payload, cause))
            .ok_or_else(|| mailbox.host_name(origin.host))
    };
    let answer = match answer {
        Ok(answer) => answer,
        Err(host) => return frame.echo(format!("mock: not sent · {host} away")),
    };
    spawn(async move {
        if let Err(error) = answer.await {
            frame.echo(format!("mock: not sent · {error:#}"));
        }
    });
}

/// An `html` block, run sandboxed off the window's thread while its thread
/// is in view; hidden, it runs nothing, and shown again it starts afresh.
#[component]
fn Mock(block: HtmlBlock, talks: Option<Origin>, region: String) -> Element {
    let here = use_here();
    let shown = use_memo(move || here.shown());
    // Hidden, it keeps the room it took, so the thread is laid out as it
    // was left.
    let height = use_signal(|| 0.0f32);
    if !shown() {
        return rsx! { div { class: "rho-island", style: "height: {height}px;" } };
    }
    rsx! { LiveMock { block, talks, region, height } }
}

/// A running island in the message `region`. A press in it, by a click or
/// a pick, leaves the keys with the thread in `NOR`; a field takes them,
/// in `MOCK`, until `escape`. The focus moving to another message takes
/// its focus ring away, so `enter` there is that message's.
#[component]
fn LiveMock(
    block: HtmlBlock,
    talks: Option<Origin>,
    region: String,
    height: Signal<f32>,
) -> Element {
    let frame = use_frame();
    let mailbox = use_mailbox();
    let island = use_island(
        move || block.clone(),
        move || {
            talks.map(|origin| -> Box<dyn FnMut(MockPayload, MockCause)> {
                Box::new(move |payload, cause| talk_back(frame, mailbox, origin, payload, cause))
            })
        },
    );
    let mut room = height;
    use_effect(move || room.set(island.height()));
    let Islands {
        focused: mut in_island,
        mut held,
    } = use_context::<Islands>();
    let mut mode = use_here().mode;
    // The island pressed in is the one the keys act on, and the only one
    // with a focus; a press that put its focus in a field gives the field
    // the keys.
    use_effect(move || {
        if island.presses() == 0 {
            return;
        }
        let before = *held.peek();
        if before != Some(Held::Live(island)) {
            if let Some(Held::Live(before)) = before {
                before.blur();
            }
            held.set(Some(Held::Live(island)));
        }
        if island.focused_now() == Some(TargetAction::Focus) {
            mode.set(Mode::Mock);
            island.take_keys();
        }
    });
    // `j`, `k` or any other move of the thread's focus to another message
    // leaves the island: nothing in it keeps the focus, and `enter` and
    // `escape` are the thread's again.
    let reader = use_context::<Reader>();
    use_effect(move || {
        let on = reader.focused();
        if on.as_deref() != Some(region.as_str()) && *held.peek() == Some(Held::Live(island)) {
            island.blur();
            held.set(None);
        }
    });
    // Gone while it held the keys: they do nothing until `escape`.
    use_drop(move || {
        if *held.peek() == Some(Held::Live(island)) {
            held.set(Some(Held::Gone));
        }
    });
    rsx! {
        Island {
            island,
            onfocus: move |_| in_island.set(true),
            onblur: move |_| in_island.set(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use dioxus_native::prelude::keyboard_types::Location;
    use dioxus_native::prelude::{HasKeyboardData, ModifiersInteraction};

    use super::*;

    struct Pressed(Key, Modifiers);

    impl ModifiersInteraction for Pressed {
        fn modifiers(&self) -> Modifiers {
            self.1
        }
    }

    impl HasKeyboardData for Pressed {
        fn key(&self) -> Key {
            self.0.clone()
        }

        fn code(&self) -> Code {
            Code::Unidentified
        }

        fn location(&self) -> Location {
            Location::Standard
        }

        fn is_auto_repeating(&self) -> bool {
            false
        }

        fn is_composing(&self) -> bool {
            false
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    fn chord(key: Key, modifiers: Modifiers) -> KeyboardData {
        KeyboardData::new(Pressed(key, modifiers))
    }

    fn letter(c: &str) -> KeyboardData {
        chord(Key::Character(c.into()), Modifiers::empty())
    }

    /// `enter` sends the draft, a completion first taking it when one is
    /// open, and `ctrl-enter` sends whatever is open; `shift-enter` writes
    /// a new line, as `alt-enter` is no send either.
    #[test]
    fn enter_sends_the_draft_and_shift_enter_does_not() {
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(
            draft_send(&chord(enter.clone(), Modifiers::empty())),
            Some(DraftSend::OrComplete)
        );
        assert_eq!(
            draft_send(&chord(enter.clone(), Modifiers::CONTROL)),
            Some(DraftSend::Now)
        );
        assert_eq!(draft_send(&chord(enter.clone(), Modifiers::SHIFT)), None);
        assert_eq!(
            draft_send(&chord(enter.clone(), Modifiers::SHIFT | Modifiers::CONTROL)),
            None
        );
        assert_eq!(draft_send(&chord(enter, Modifiers::ALT)), None);
        assert_eq!(draft_send(&letter("j")), None);
    }

    /// In `NOR` on the draft `enter` and `ctrl-enter` send, as while
    /// writing; `shift-enter` writes a new line rather than sending.
    #[test]
    fn shift_enter_on_the_draft_in_normal_writes_a_new_line() {
        let enter = Key::Named(NamedKey::Enter);
        let pressed = |modifiers| normal_enter(&chord(enter.clone(), modifiers));
        assert_eq!(pressed(Modifiers::empty()), Some(NormalEnter::Send));
        assert_eq!(pressed(Modifiers::CONTROL), Some(NormalEnter::Send));
        assert_eq!(pressed(Modifiers::SHIFT), Some(NormalEnter::NewLine));
        assert_eq!(
            pressed(Modifiers::SHIFT | Modifiers::CONTROL),
            Some(NormalEnter::NewLine)
        );
        assert_eq!(pressed(Modifiers::ALT), None);
        assert_eq!(pressed(Modifiers::SHIFT | Modifiers::ALT), None);
        assert_eq!(normal_enter(&letter("j")), None);
    }

    /// `j` leaves a draft of many lines for the mail only from its last
    /// line, as down does; above it, it is the draft's own line down. `k`
    /// is the draft's always, and the scroll keys leave from any line.
    #[test]
    fn j_leaves_the_draft_only_from_its_last_line() {
        assert!(!leaves_draft(&letter("j"), false));
        assert!(leaves_draft(&letter("j"), true));
        let down = chord(Key::Named(NamedKey::ArrowDown), Modifiers::empty());
        assert!(!leaves_draft(&down, false));
        assert!(leaves_draft(&down, true));
        assert!(!leaves_draft(&letter("k"), true));
        assert!(leaves_draft(
            &chord(Key::Character("d".into()), Modifiers::CONTROL),
            false
        ));
        assert!(leaves_draft(&letter("G"), false));
        // `alt-j` is no step.
        assert!(!leaves_draft(
            &chord(Key::Character("j".into()), Modifiers::ALT),
            true
        ));
    }

    fn shown(from: Address, standing: Standing) -> Shown {
        Shown {
            key: "m7".into(),
            id: Some(ThreadId {
                host: EndpointId([4; 32]),
                message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(7)),
            }),
            voice: None,
            from,
            at: rho_agent_types::UnixMs(0),
            text: "```html\n<button>b</button>\n```".into(),
            version: 9,
            rows: 1,
            images: Vec::new(),
            pasted: Vec::new(),
            standing,
            flash: None,
            tangent: None,
        }
    }

    fn message(key: &str, from: Address, version: u64) -> Rc<Shown> {
        let mut message = shown(from, Standing::Logged);
        message.key = key.to_owned();
        message.version = version;
        Rc::new(message)
    }

    fn messages(shown: &[Rc<Shown>]) -> Messages {
        Messages::new(vec![shown.iter().cloned().collect()])
    }

    /// Closed before its first entry, a `🔒` thread with nothing written
    /// in it leaves nothing; with words, they are its first entry, without
    /// the blank lines around them.
    #[test]
    fn a_local_thread_closed_unsent_keeps_only_its_words() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        let marks = Marks::default();
        let fork = LocalThreadId(uuid::Uuid::from_u128(7));
        let key = ThreadKey::Local(fork);
        let drafted = |text: &str| LocalDraft {
            draft: Draft {
                text: text.into(),
                ..Draft::default()
            },
            editing: None,
        };
        mailbox.set_local_draft(fork, drafted(" \n\n"));
        assert!(closed(&mut mailbox, &marks, key).is_empty());
        assert!(
            mailbox.local_draft(fork).is_empty(),
            "the blank lines go too"
        );

        mailbox.set_local_draft(fork, drafted("\n  the big bag\n\n"));
        let writes = closed(&mut mailbox, &marks, key);
        assert!(
            matches!(
                writes.as_slice(),
                [Write::Note { note, body: Some(body), .. }]
                    if *note == fork.0 && body == "the big bag"
            ),
            "{writes:?}"
        );
    }

    /// Only an agent's message over another agent's is set apart: a turn
    /// between the user and an agent, either way, and rho's own word on
    /// the thread keep the rhythm.
    #[test]
    fn only_an_agents_message_over_an_agents_is_set_apart() {
        let agent = || {
            Address::Agent(
                rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(1))
                    .unwrap(),
            )
        };
        let from = |from: Address| shown(from, Standing::Logged);
        assert!(back_to_back(&from(agent()), &from(agent())));
        assert!(!back_to_back(&from(agent()), &from(Address::User)));
        assert!(!back_to_back(&from(Address::User), &from(agent())));
        assert!(!back_to_back(&from(Address::User), &from(Address::User)));
        assert!(!back_to_back(&from(Address::StartFailed), &from(agent())));
        assert!(!back_to_back(&from(agent()), &from(Address::StartFailed)));
    }

    /// The line under a message its one tangent starts at names the
    /// tangent and counts its messages, with no `1 tangent` and no time.
    #[test]
    fn a_tangent_line_is_its_name_and_its_messages() {
        let tangent = |messages| Tangent {
            thread: ThreadKey::Local(LocalThreadId(uuid::Uuid::from_u128(1))),
            name: "aside".into(),
            messages,
        };
        assert_eq!(tangent_line(&tangent(3)), "↳ aside · 3 messages");
        assert_eq!(tangent_line(&tangent(1)), "↳ aside · 1 message");
    }

    /// A thread not in the mail says why: being read, its host being
    /// reached or read in, its host away, or truly none.
    #[test]
    fn a_missing_thread_says_where_its_host_stands() {
        let at = |reach, caught_up| {
            missing(
                true,
                Some(Missing {
                    host: "lab".into(),
                    reach,
                    caught_up,
                }),
            )
        };
        assert_eq!(missing(false, None), "reading the mail…");
        assert_eq!(at(Some(Reach::Connecting), false), "connecting to lab…");
        assert_eq!(at(Some(Reach::Online), false), "connecting to lab…");
        assert_eq!(at(Some(Reach::Online), true), "no such thread");
        assert_eq!(at(Some(Reach::Away), true), "unavailable · lab away");
        assert_eq!(
            at(Some(Reach::NeedsYou), false),
            "unavailable · lab needs you"
        );
        assert_eq!(at(None, false), "unavailable · its host is not attached");
        assert_eq!(missing(true, None), "no such thread");
    }

    /// News under a stuck draft is anything someone else wrote since: an
    /// agent's message landing, and an agent's edit of an older message,
    /// which moves no message's place; the user's own reply is none.
    #[test]
    fn an_agents_edit_is_news_as_a_new_message_is() {
        let agent = Address::Agent(
            rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(1)).unwrap(),
        );
        let was = [message("m1", agent, 1), message("m2", Address::User, 2)];
        let before = Latest::of(&messages(&was), 2);

        // The agent edits m1: the newest is still the user's m2.
        let edited = [message("m1", agent, 3), message("m2", Address::User, 2)];
        let now = Latest::of(&messages(&edited), 3);
        assert!(now.is_news_since(&before, &messages(&edited)));

        // The user's own reply lands: no news.
        let replied = [
            message("m1", agent, 1),
            message("m2", Address::User, 2),
            message("m4", Address::User, 4),
        ];
        let now = Latest::of(&messages(&replied), 4);
        assert!(!now.is_news_since(&before, &messages(&replied)));

        // The user edits their own: no news either.
        let mine = [message("m1", agent, 1), message("m2", Address::User, 5)];
        let now = Latest::of(&messages(&mine), 5);
        assert!(!now.is_news_since(&before, &messages(&mine)));

        // An agent's message lands.
        let landed = [
            message("m1", agent, 1),
            message("m2", Address::User, 2),
            message("m6", agent, 6),
        ];
        let now = Latest::of(&messages(&landed), 6);
        assert!(now.is_news_since(&before, &messages(&landed)));
        assert!(
            !now.is_news_since(&now, &messages(&landed)),
            "nothing since"
        );
    }

    /// Only an agent's message the host has talks back, and to itself: the
    /// user's, rho's, a reply on its way and one taken back are read-only.
    #[test]
    fn only_an_agents_logged_message_holds_a_mock_that_talks_back() {
        let agent =
            rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(1)).unwrap();
        assert_eq!(
            talks_back(&shown(Address::Agent(agent), Standing::Logged)),
            Some(Origin {
                host: EndpointId([4; 32]),
                island: MessageVersion {
                    message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(7)),
                    version: rho_agent_types::ChatSeq(9),
                },
            })
        );
        let system = Address::System {
            agent,
            stop: rho_agent_types::Stop::Stuck,
            since: rho_agent_types::UnixMs(0),
        };
        for (from, standing) in [
            (Address::User, Standing::Logged),
            (system, Standing::Logged),
            (Address::StartFailed, Standing::Logged),
            (Address::Agent(agent), Standing::TakenBack),
            (Address::Agent(agent), Standing::Sending),
        ] {
            assert_eq!(
                talks_back(&shown(from, standing.clone())),
                None,
                "{from:?} {standing:?}"
            );
        }
        let mut sending = shown(Address::Agent(agent), Standing::Logged);
        sending.id = None;
        assert_eq!(talks_back(&sending), None);
    }

    /// The event carries the mock's own message and version; a payload
    /// that names another thread or message is only words for the agent.
    #[test]
    fn a_mock_event_carries_its_own_message_never_one_it_names() {
        let origin = Origin {
            host: EndpointId([4; 32]),
            island: MessageVersion {
                message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(7)),
                version: rho_agent_types::ChatSeq(9),
            },
        };
        let payload =
            MockPayload::parse(r#"{"thread":3,"message":5,"island":{"message":5,"version":5}}"#)
                .unwrap();
        let event = mock_event(origin, payload.clone(), MockCause::Script { nth: 0 });
        assert_eq!(event.island, origin.island);
        assert_eq!(event.payload, payload);
    }

    /// Only an agent's message runs its `html` blocks; the user's own
    /// shows them as code, whatever was pasted into it.
    #[test]
    fn only_an_agents_message_runs_its_mocks() {
        let agent =
            rho_agent_types::AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(1)).unwrap();
        assert_eq!(fences(&Address::Agent(agent)), Fences::Islands);
        assert_eq!(fences(&Address::User), Fences::Code);
    }

    /// In `MOCK` a mock that is gone takes every key and does nothing, as
    /// does none at all, until `escape` (which the frame keeps).
    #[test]
    fn a_dead_mock_leaves_the_keys_inert() {
        assert_eq!(mock_key(Some(Held::Gone)), Keyed::Handled);
        assert_eq!(mock_key(None), Keyed::Handled);
    }

    #[test]
    fn a_quote_opens_by_its_place_in_the_whole_message() {
        let html = r#"<p>a</p><div class="rho-quote">1</div><div class="rho-quote">2</div>"#;
        // This part's quotes are the message's third and fourth.
        let (opened, count) = open_quotes(html, "local-7", 2, |index| index == 3);
        assert_eq!(count, 2);
        assert_eq!(
            opened,
            concat!(
                r#"<p>a</p><div class="rho-quote" data-pick="quote-local-7-2">1</div>"#,
                r#"<div class="rho-quote open" data-pick="quote-local-7-3">2</div>"#,
            )
        );
        // The mark names the quote again, though the key has a `-` in it.
        assert_eq!(
            quote_picked("quote-local-7-3"),
            Some(("local-7".to_owned(), 3))
        );
        assert_eq!(quote_picked("tangent-m3"), None);
    }

    /// The page's own marker is said once: a stop that is both the card's
    /// word and the work's is said once. A card that only waits says
    /// nothing; what the work is doing is said after the card's word, and
    /// what the workset may do on `main` between them.
    #[test]
    fn each_marker_is_said_once_in_its_order() {
        let now = Zoned::now();
        let none = rho_dealer::facts::Facts(&[]);
        let said = |card, pushes, work| -> Vec<(String, &'static str)> {
            markers(none, card, false, pushes, work, &now)
        };
        let ms = |minutes: i64| {
            rho_agent_types::UnixMs((now.timestamp().as_millisecond() + minutes * 60_000) as u64)
        };
        assert_eq!(
            said(Some(CardKind::Stop("failed")), None, Some("failed")),
            [("failed".to_owned(), "attention")]
        );
        assert_eq!(
            said(
                Some(CardKind::Stop("failed")),
                Some(Mark::ShipIt { until: ms(28) }),
                Some("working")
            ),
            [
                ("failed".to_owned(), "attention"),
                ("ship-it · 28m".to_owned(), "quiet"),
                ("working".to_owned(), "quiet"),
            ]
        );
        assert_eq!(
            said(None, Some(Mark::Refused { at: ms(-3) }), None),
            [("main push refused · 3m".to_owned(), "attention")]
        );
        assert_eq!(
            said(Some(CardKind::Waits), None, None),
            Vec::<(String, &str)>::new()
        );
    }

    /// A thread whose agent cannot reach its model says `stuck` in its
    /// title row, quietly, as its host's work says it: there is no stop
    /// mail, so no card's word comes before it.
    #[test]
    fn a_stuck_thread_says_so_quietly_in_its_title_row() {
        let thread = rho_agent_types::MessageId(rho_agent_types::ChatSeq(3));
        let mut chat = rho_chat::HostChat::default();
        let stuck = rho_agent_types::ThreadWork::Stuck {
            provider: "gpt".into(),
            trouble: rho_agent_types::ModelTrouble::Unreachable,
            since: rho_agent_types::UnixMs(1),
        };
        chat.set_work(vec![(thread, stuck)]);
        let work = chat.work(thread).map(|work| work.words());
        assert_eq!(
            markers(
                rho_dealer::facts::Facts(&[]),
                None,
                false,
                None,
                work,
                &Zoned::now()
            ),
            [("stuck".to_owned(), "quiet")]
        );
    }

    /// A thread a skip holds out says how long is left of it; a skip the
    /// deal no longer holds, as the thread says more since, says nothing.
    #[test]
    fn a_skip_that_holds_says_what_is_left_of_it() {
        use rho_dealer::facts::{Device, Dwell, Entry, Fact, Facts, Seen};
        let now = Zoned::now();
        let skipped = [Entry {
            device: Device([1; 16]),
            at: now.checked_sub(jiff::SignedDuration::from_mins(6)).unwrap(),
            fact: Fact::Skip {
                node: rho_dealer::Address::new("thread", "clock"),
                seen: Seen::Topic(3),
                dwell: Dwell::Read,
            },
        }];
        let said = |held| markers(Facts(&skipped), None, held, None, None, &now);
        assert_eq!(said(true), [("skipped · 14m".to_owned(), "quiet")]);
        assert!(said(false).is_empty());
    }

    /// The title row says the one verdict that holds the thread, the last
    /// said: `snoozed · 2h` for what is left of a snooze, `reminder ·
    /// tomorrow 09:00` for when a reminder deals, `muted` for a mute,
    /// which replaces the snooze until it is taken back. Nothing once a
    /// snooze is over.
    #[test]
    fn the_title_row_says_the_verdict_that_holds() {
        use jiff::tz::TimeZone;
        use rho_dealer::facts::{Device, Entry, Fact};
        use rho_dealer::until::Until;
        let tz = TimeZone::fixed(jiff::tz::offset(2));
        let at = |day: i8, hour: i8, minute: i8| {
            jiff::civil::date(2026, 11, day)
                .at(hour, minute, 0, 0)
                .to_zoned(tz.clone())
                .unwrap()
        };
        let now = at(29, 10, 0);
        let node = rho_dealer::Address::new("thread", "clock");
        let entry = |minute: i8, fact| Entry {
            device: Device([1; 16]),
            at: at(29, 9, minute),
            fact,
        };
        let snooze = entry(
            0,
            Fact::Snooze {
                node: node.clone(),
                until: Until::At(at(29, 12, 0).datetime()),
            },
        );
        let mute = entry(1, Fact::Mute { node: node.clone() });
        let mut marks = Marks::default();
        let said = |marks: &Marks| verdict(marks.get(&node).facts(), &now);
        assert_eq!(said(&marks), None);
        marks.apply([snooze.clone()]);
        assert_eq!(said(&marks).as_deref(), Some("snoozed · 2h"));
        marks.apply([mute.clone()]);
        assert_eq!(said(&marks).as_deref(), Some("muted"), "not both");
        marks.apply([entry(2, Fact::Retract { of: mute.id() })]);
        assert_eq!(
            said(&marks).as_deref(),
            Some("snoozed · 2h"),
            "the mute undone, the snooze holds again"
        );
        marks.apply([entry(
            3,
            Fact::Remind {
                node: node.clone(),
                until: Until::At(at(30, 9, 0).datetime()),
            },
        )]);
        assert_eq!(said(&marks).as_deref(), Some("reminder · tomorrow 09:00"));
        // Over: the thread is back, and nothing holds it.
        let later = at(30, 9, 0);
        assert_eq!(verdict(marks.get(&node).facts(), &later), None);
    }

    /// The 21st image, or one whose base64 is over 10 MiB, is refused as
    /// it is pasted; the 20th, and one exactly at the limit, are taken.
    #[test]
    fn a_draft_takes_images_up_to_what_its_host_takes() {
        let at_limit = 10 * 1024 * 1024 / 4 * 3;
        assert_eq!(refuses_image(19, 1), None);
        assert_eq!(refuses_image(0, at_limit), None);
        assert_eq!(
            refuses_image(20, 1).as_deref(),
            Some("image not attached: a message takes 20 at most")
        );
        assert_eq!(
            refuses_image(0, at_limit + 1).as_deref(),
            Some("image not attached: larger than 10 MiB")
        );
    }
}
