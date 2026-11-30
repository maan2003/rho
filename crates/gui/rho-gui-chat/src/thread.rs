//! `thread:<endpoint>/<message>`: one thread as rho-gui reads it, the
//! draft at the top and the mail under it, newest first.
//!
//! The point starts on the draft. The messages read as rho-gui read a
//! read-only buffer ([`rho_gui_reading`]): `j`/`k` go a line at a time
//! into and through them, `gg` back to the draft and `G` to the oldest
//! message, with Helix's motions, selections, `/` search and `y`; `>`
//! quotes the lines selected in one message into the draft. `i`, `a`, `r`
//! or `enter` write in the draft (`INS`), where `ctrl-enter` sends and
//! `escape` gives the keys back. With the point on the draft, `NOR`'s
//! keys are the draft's own Helix keys, as in rho-gui's one editor, but
//! for those that leave it: `j` off its last line, `k` off its first,
//! `gg`, `G` and the window's keys; from a message, `A`, `I`, `o` and `O`
//! write at the draft's end as `i` does. On a link, `enter` opens it as a
//! page instead. A message with a tangent under it has a quiet line below,
//! `↳ 1 tangent · name · 2 messages · 14:02`, and `enter` on the line opens
//! the tangent.
//!
//! An `html` block runs as an island. `gf` labels the targets of the
//! islands in view, as rho-browser's hints do; typing a label clicks its
//! target, or focuses a field, which then takes the keys in `INS` until
//! `escape`, as a click into the island does.
//!
//! The user's private replies hang under the message they are about,
//! quiet and slanted: notes only their devices hold. `alt-r` (`reply
//! privately`) writes the one under the message at the cursor, the
//! newest it has or a new one, in `INS`; `escape` keeps it. What is typed
//! goes through the notes' one `Typing`, so the note reads the same from
//! `Notes`, and opening the note from there lands here, on its message.
//!
//! A message too tall for the thread's visible height reads in columns
//! (`chat.a long message reads as a strip of columns`): its words box is a
//! rho strip, declared once in `chat.css`, and Blitz lays each message out
//! as one column, two balanced or a strip that scrolls sideways a column at
//! a time as the point moves through them.
//!
//! Each message is a component of its own whose props are what it shows
//! and whether the cursor is on it, so a move draws the two messages it
//! changes and no other. Only the messages near the view are in the page
//! ([`listing`]); a key that reaches another has it drawn first.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::{Code, NamedKey};
use dioxus_native::prelude::*;
use jiff::Zoned;
use rho_agent_types::{Address, AgentId};
use rho_agents_client::AgentMap;
use rho_chat::ThreadId;
use rho_chat::git::GitAsks;
use rho_chat::outbox::Outgoing;
use rho_dealer::Addressed as _;
use rho_dealer::facts::{Seen, Snooze};
use rho_dealer::rank::CardKind;
use rho_dealer::when::until_said;
use rho_gui_content::{
    Attached, HtmlBlock, Images, Island, IslandHandle, IslandKey, Part, TargetAction, island_key,
    render_message, use_island, use_island_picker,
};
use rho_gui_editor::{Editor, Height, NormalKey, Options, TextEditor, use_editor};
use rho_gui_frame::{
    Behaviour, CardHere, Command, Dealt, Frame, Heading, Insets, Keyed, Mode, Newest, Prompt,
    ScreenProps, SearchPoint, Spelling, Target, Windowed, use_frame, use_here, use_list_window,
    use_screen, use_shown_memo,
};
use rho_gui_reading::{Left, Quote, Reader, SearchEnd, use_reader};
use rho_notes::note::{NoteId, Typing, WRITE_AFTER, excerpt, new_note_marks, private_reply};

use crate::view::{self, Shown, Standing, Tangent};
use crate::{deliver, use_mailbox};

pub(crate) mod commands;
pub(crate) mod flashes;
mod listing;

use commands::{
    FORK_THREAD, OPEN_UNDER_CURSOR, Opens, QUOTE_MESSAGE, SEND_MESSAGE, WRITE_REPLY_AGAIN,
};

/// How long a reply reads as sent before it turns quiet, while the host
/// does not have it yet (`design.slow send`).
const SLOW_SEND: Duration = Duration::from_secs(2);

pub static REPLY_PRIVATELY: Spelling = Spelling {
    name: "reply privately",
    aliases: &[
        ("private reply", 9),
        ("note on message", 7),
        ("annotate message", 5),
    ],
    argument: None,
};

/// What the key of a private reply's region starts with: the point moves
/// through replies as through messages.
const REPLY_REGION: &str = "private-";

fn reply_region(note: NoteId) -> String {
    format!("{REPLY_REGION}{}", note.0)
}

/// A reader region's key for the tangent line under a message.
const TANGENT_REGION: &str = "tangent-";

/// The reader region of the tangent line under the message `key`.
fn tangent_region(key: &str) -> String {
    format!("{TANGENT_REGION}{key}")
}

/// What a private reply being written reads above its words.
const PRIVATE_SEPARATOR: &str = "── private · only you see this · escape keeps it";

/// The private reply being written: the note, and the message it is
/// under.
#[derive(Clone, Copy, PartialEq)]
struct Private {
    note: NoteId,
    under: ThreadId,
}

/// A private reply as it hangs under its message.
#[derive(Clone, Debug, PartialEq)]
struct Reply {
    note: NoteId,
    /// When it was written, as a thread says a time.
    when: String,
    body: String,
}

impl Reply {
    /// The line above its words.
    fn head(&self) -> String {
        format!("🔒 you · {}", self.when)
    }
}

/// Where the thread writes a private reply: which one is open, the
/// editor, and the text the two last agreed on. Cheap to copy.
#[derive(Clone, Copy)]
struct Tail {
    open: Signal<Option<Private>>,
    editor: TextEditor,
    synced: Signal<String>,
}

/// The reply being written under a message, and the editor it is
/// written in.
#[derive(Clone, Copy, PartialEq)]
struct Writing {
    note: NoteId,
    editor: TextEditor,
}

/// The private replies hanging under `message`, of all of them by the
/// node they are about.
fn replies_of(all: &HashMap<ThreadId, Vec<Reply>>, message: &Shown) -> Vec<Reply> {
    message
        .id
        .and_then(|id| all.get(&id).cloned())
        .unwrap_or_default()
}

/// The agents system's command that opens the transcript at the step that
/// wrote the message under the point.
const OPEN_TRANSCRIPT: &str = "open transcript";

/// Where the reader left each thread whose screen went, with how far the
/// thread read when the user last had it in view (`chat.Thread.open`).
/// The window's, not kept across a restart.
#[derive(Clone, Copy)]
pub(crate) struct Lefts(CopyValue<HashMap<ThreadId, (u64, Left)>>);

impl Default for Lefts {
    fn default() -> Self {
        Self(CopyValue::new(HashMap::new()))
    }
}

/// How far a thread read when the user last had it in view, and whether
/// they still do.
#[derive(Clone, Copy)]
struct Viewed {
    through: u64,
    shown: bool,
}

/// The `thread:` screen.
#[allow(non_snake_case)]
pub fn Thread(ScreenProps { address }: ScreenProps) -> Element {
    let id = ThreadId::from_address(&address).expect("the system opens only thread addresses here");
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
        let touched = mailbox.chat(id.host).map(|chat| chat.touched(id.message));
        let local: Vec<Outgoing> = mailbox.local_in(id).into_iter().cloned().collect();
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
        drawn_from.read();
        older.read();
        let mailbox = mailbox.peek();
        // A message made again serves the images it attaches.
        let offer = |mail: &rho_agent_types::Message| {
            if let Some(images) = &images {
                for (image, data) in view::attached(id.host, mail) {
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
    // The project it is in, beside its name: named again only as its
    // name changes, not as the user types the draft, which the mailbox
    // holds too. Hidden, both wait: mail to other threads does not name
    // it again.
    let project_name = use_shown_memo(move || {
        let mailbox = mailbox.read();
        let chat = mailbox.chat(id.host)?;
        let parent = chat.message(id.message)?.parent?;
        chat.is_project(parent)
            .then(|| Some((parent, chat.name(parent)?)))
            .flatten()
    });
    let project = use_shown_memo(move || {
        let (parent, _) = project_name.read().clone()?;
        mailbox.peek().project_address(ThreadId {
            host: id.host,
            message: parent,
        })
    });
    // What the page is marked with, beside its name.
    // Drawn again each minute, so a snooze's marker goes when it ends;
    // read at the time of drawing, so an unsnooze, which ends it now,
    // takes it off at once.
    let minute = rho_gui_frame::use_minute(frame);
    // Each thing a marker says, read apart: a rank reads the hand for
    // this thread's card, mail reads what its work is doing, and neither
    // reads the other's. Hidden, they wait.
    let address = id.address();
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
    let asking = use_shown_memo(move || {
        let (asks, map) = frame
            .published::<Signal<GitAsks>>()
            .zip(frame.published::<Signal<AgentMap>>())?;
        let asks = asks.read();
        let waiting = asks.waiting_in(&map.read(), &mailbox.read(), id);
        waiting.first().map(|(_, waiting)| waiting.action())
    });
    let work = use_shown_memo(move || {
        let mailbox = mailbox.read();
        mailbox
            .chat(id.host)?
            .work(id.message)
            .map(|work| work.words())
    });
    let markers = use_shown_memo({
        let address = address.clone();
        move || {
            minute.read();
            let attention = frame.attention();
            let attention = attention.read();
            markers(
                attention.marks.get(&address).facts(),
                card(),
                asking(),
                work(),
                &Zoned::now(),
            )
        }
    });
    // The draft, as the mailbox keeps it; every change is written back.
    let editor = use_editor(move || Options::new(mailbox.peek().draft(id), Height::Content));
    // Since the mail was scrolled from its top, sticking the draft there,
    // an agent wrote, which the user has not seen yet.
    let mut news = use_signal(|| false);
    // A thread opens with the point after the draft's last letter.
    use_hook(move || {
        let (mut editor, end) = (editor, mailbox.peek().draft(id).len());
        editor.select(end, end);
    });
    use_effect(move || {
        let text = editor.text();
        if mailbox.peek().draft(id) != text {
            let mut mailbox = mailbox;
            mailbox.write().set_draft(id, text);
        }
    });
    let here = use_here();
    let mode = here.mode;
    // An island holds the focus: in `INS` the keys are its own.
    let islands = use_context_provider(|| Islands {
        focused: Signal::new(false),
        held: Signal::new(None),
    });
    let in_island = islands.focused;
    // `gf` labels the targets of the islands in view, to pick by keys.
    let picker = use_island_picker();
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
    use_hook(move || reader.enclose(QUOTE));
    // Writing, the point is not drawn among the messages.
    use_effect(move || reader.show(mode() != Mode::Insert));
    // The notes' one `Typing`; a window without notes writes no private
    // replies.
    let typed_notes = use_hook(move || frame.published::<Signal<Typing>>());
    let private = use_signal(|| None::<Private>);
    let private_editor = use_editor(|| Options::new("", Height::Content));
    // The text the editor and the model last agreed on.
    let mut private_synced = use_signal(String::new);
    let tail = Tail {
        open: private,
        editor: private_editor,
        synced: private_synced,
    };
    // The user typed: the model holds it until it is written.
    use_effect(move || {
        let text = private_editor.text();
        let Some(open) = *private.peek() else {
            return;
        };
        if *private_synced.peek() == text {
            return;
        }
        private_synced.set(text.clone());
        if let Some(typing) = typed_notes {
            typed(frame, typing, open.note, text);
        }
    });
    // `escape`, or another screen: the reply is kept, written at once.
    use_effect(move || {
        let writing = mode() == Mode::Insert && here.shown();
        let Some(open) = *private.peek() else {
            return;
        };
        if writing {
            return;
        }
        let mut private = private;
        private.set(None);
        if let Some(typing) = typed_notes {
            save(frame, typing, open.note);
        }
    });
    use_drop(move || {
        if let (Some(open), Some(typing)) = (*private.peek(), typed_notes) {
            save(frame, typing, open.note);
        }
    });

    // The message the point is in, as an index into reading order; `None`
    // on the draft at the top, where a thread opens.
    let selected = move || {
        let key = reader.point()?;
        let opened = opened.peek();
        opened.as_ref()?.1.iter().position(|shown| shown.key == key)
    };
    // The private reply the point is on, and the message it hangs
    // under, as an index into reading order.
    let on_reply = move || -> Option<(usize, NoteId)> {
        let key = reader.point()?;
        if !key.starts_with(REPLY_REGION) {
            return None;
        }
        let opened = opened.peek();
        let attention = frame.attention();
        let marks = &attention.peek().marks;
        opened
            .as_ref()?
            .1
            .iter()
            .enumerate()
            .find_map(|(at, shown)| {
                let note = marks
                    .replies_to(&shown.id?.address())
                    .into_iter()
                    .filter_map(|(address, _)| NoteId::from_address(address))
                    .find(|note| reply_region(*note) == key)?;
                Some((at, note))
            })
    };
    // The agent whose fold line of earlier flashes the point is on.
    let on_earlier = move || -> Option<AgentId> {
        let key = reader.point()?;
        flashes::earlier_at(opened.peek().as_ref()?.1.iter(), &key)
    };
    // The message whose tangent line the point is on.
    let on_tangent = move || -> Option<usize> {
        let key = reader.point()?;
        let message = key.strip_prefix(TANGENT_REGION)?;
        let opened = opened.peek();
        opened
            .as_ref()?
            .1
            .iter()
            .position(|shown| shown.key == message && shown.tangent.is_some())
    };
    // The message under the cursor, its words, and the private reply
    // under it the point is on. A tangent line is its message's, as a
    // private reply is.
    let under = move || -> Option<(ThreadId, String, Option<NoteId>)> {
        let (at, note) = match selected() {
            Some(at) => (at, None),
            None => on_reply()
                .map(|(at, note)| (at, Some(note)))
                .or_else(|| on_tangent().map(|at| (at, None)))?,
        };
        let opened = opened.peek();
        let shown = opened.as_ref()?.1.get(at)?;
        Some((shown.id?, excerpt(shown.text.split_whitespace()), note))
    };
    // An agent wrote the message under the cursor, or rho said it for one.
    let under_agent = move || {
        let Some(at) = selected() else {
            return false;
        };
        let opened = opened.peek();
        opened
            .as_ref()
            .and_then(|(_, shown, _)| shown.get(at))
            .is_some_and(|shown| matches!(shown.from, Address::Agent(_) | Address::System { .. }))
    };
    // On a private reply, it is written in again.
    let reply_privately = move || match (under(), typed_notes) {
        (Some((message, _, note)), Some(typing)) => {
            tail.open(frame, typing, mode, message, note);
            true
        }
        _ => false,
    };
    // Opened for a private reply under one of its messages (from
    // `Notes`), or a line `Places` found in one: the point lands on that
    // message. A line found in the draft opens the thread as it was.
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
        if let Some(shown) = shown
            .iter()
            .find(|shown| shown.id.is_some_and(|id| id.address() == address))
        {
            reader.to(shown.key.clone());
        }
    });
    // An agent's message lands below the draft while the draft is stuck:
    // it shows `↑ new` until the mail is scrolled back to the top
    // (`chat.new messages land below the draft`).
    let mut newest = use_signal(|| None::<String>);
    use_effect(move || {
        let opened = opened.read();
        let Some(last) = opened.as_ref().and_then(|(_, shown, _)| shown.last()) else {
            return;
        };
        let before = newest.peek().clone();
        if before.as_ref() == Some(&last.key) {
            return;
        }
        newest.set(Some(last.key.clone()));
        if before.is_some() && !reader.at_top() && last.from != Address::User {
            news.set(true);
        }
    });
    use_effect(move || {
        if reader.at_top() && *news.peek() {
            news.set(false);
        }
    });
    // `chat.Thread.open`: brought back into view after news, the thread
    // opens at the draft; otherwise as the reader left it, even when its
    // screen went in between.
    let lefts = use_hook(move || frame.published::<Lefts>());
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
                hid.set(Some(reader.left()));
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
        let left = || lefts.and_then(|lefts| lefts.0.peek().get(&id).cloned());
        match before {
            None => {
                if let Some((seen, left)) = left()
                    && seen == through
                {
                    reader.back(left);
                }
            }
            Some(before) if !before.shown && before.through != through => {
                hid.set(None);
                reader.leave();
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
    use_drop(move || {
        if let (Some(mut lefts), Some(viewed)) = (lefts, *viewed.peek()) {
            lefts.0.write().insert(id, (viewed.through, reader.left()));
        }
    });
    // `enter` in a message (`chat.Thread` keys): a private reply is
    // written in again; a tangent line opens the tangent; a link under
    // the point opens as a page; a quote
    // opens whole, or folds again; elsewhere in a message an agent wrote,
    // the work that wrote it opens.
    let what_opens = move || -> Option<Opens> {
        if on_reply().is_some() {
            return Some(Opens::Reply);
        }
        if let Some(at) = on_tangent() {
            let opened = opened.peek();
            return Some(Opens::Tangent(opened.as_ref()?.1.get(at)?.id?));
        }
        if let Some(agent) = on_earlier() {
            return Some(Opens::Flashes(agent));
        }
        let key = reader.point()?;
        if let Some(link) = reader.link() {
            return Some(Opens::Page(link));
        }
        if let Some(index) = reader.enclosing(QUOTE) {
            return Some(Opens::Quote(key, index));
        }
        under_agent().then_some(Opens::Transcript)
    };
    // Whether anything opened.
    let open_under = move || -> bool {
        match what_opens() {
            Some(Opens::Reply) => return reply_privately(),
            Some(Opens::Tangent(tangent)) => frame.open(tangent.address()),
            Some(Opens::Page(link)) => rho_gui_frame::open_link(frame, &link),
            Some(Opens::Quote(key, index)) => {
                let quote = (key.clone(), index);
                let mut open_quotes = open_quotes;
                let mut open = open_quotes.write();
                if !open.remove(&quote) {
                    open.insert(quote);
                }
                reader.to_enclosed(key, QUOTE, index);
            }
            Some(Opens::Flashes(agent)) => {
                let mut open_flashes = open_flashes;
                let mut open = open_flashes.write();
                if !open.remove(&agent) {
                    open.insert(agent);
                }
                reader.to(flashes::earlier_region(agent));
            }
            Some(Opens::Transcript) => frame.run_named(OPEN_TRANSCRIPT, None),
            None => return false,
        }
        true
    };
    // `ctrl-enter` in the draft, or `send message`: the draft goes, and
    // the keys come back to the thread with the point on the draft.
    let send = move || {
        let (mut mailbox, mut editor, mut mode) = (mailbox, editor, mode);
        let text = mailbox.peek().draft(id).trim().to_owned();
        if text.is_empty() {
            return;
        }
        let through = opened.peek().as_ref().map_or(0, |(_, _, through)| *through);
        let delivery = mailbox.write().reply(id, text, Some(Seen::Topic(through)));
        if let Some(delivery) = delivery {
            deliver(mailbox, delivery);
        }
        editor.set_text("");
        reader.leave();
        mode.set(Mode::Normal);
    };
    let thread_keys = move |key: &KeyboardData, now: Mode| -> Keyed {
        let (mut editor, mut mode) = (editor, mode);
        let ctrl = key.modifiers().contains(Modifiers::CONTROL);
        let alt = key.modifiers().contains(Modifiers::ALT);
        if now == Mode::Insert && in_island() {
            return Keyed::Passed;
        }
        // Writing a private reply: what is typed before its editor
        // has the keys goes in all the same, and nothing is sent.
        if now == Mode::Insert && private.peek().is_some() {
            if key.key() == Key::Named(NamedKey::Enter) && ctrl {
                return Keyed::Handled;
            }
            let mut editor = private_editor;
            return match editor.type_ahead(key) {
                true => Keyed::Handled,
                false => Keyed::Passed,
            };
        }
        if now == Mode::Insert {
            if key.key() == Key::Named(NamedKey::Enter) && ctrl {
                send();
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
        if reader.goto_pending()
            && key.key() == Key::Character("f".into())
            && !ctrl
            && !alt
            && picker.any()
            && let Some(view) = scroller.peek().clone()
        {
            // The reader drops its waiting `g`.
            let _ = reader.key(key);
            picker.start(view);
            return Keyed::Handled;
        }
        if alt && !ctrl && key.code() == Code::KeyR {
            return match reply_privately() {
                true => Keyed::Handled,
                false => Keyed::Passed,
            };
        }
        // `/` or `?` with the point on the draft searches the draft first,
        // as rho-gui did.
        if let Key::Character(c) = key.key()
            && (c == "/" || c == "?")
            && !ctrl
            && !alt
            && reader.point().is_none()
            && !reader.goto_pending()
        {
            search_draft_first(frame, editor, reader, c == "?");
            return Keyed::Handled;
        }
        // `gg` goes to the draft's first letter, as rho-gui's did.
        if reader.goto_pending() && key.key() == Key::Character("g".into()) && !ctrl && !alt {
            editor.select(0, 0);
        }
        // With the point on the draft, the draft is a text in `NOR` as
        // rho-gui's one editor was: its Helix keys are the editor's. Only
        // the keys that leave it are the reader's: `j` down off its last
        // line or `k` up off its first, `gg` and `G`, and what the editor does
        // not take, such as `ctrl-d` and the window's keys.
        if reader.point().is_none() && !reader.goto_pending() && !ctrl && !alt {
            let on_first_line = || !editor.text()[..editor.caret()].contains('\n');
            let on_last_line = || !editor.text()[editor.caret()..].contains('\n');
            let leaves = match key.key() {
                Key::Character(c) => {
                    c == "g"
                        || c == "G"
                        || (c == "k" && on_first_line())
                        || (c == "j" && on_last_line())
                }
                Key::Named(NamedKey::ArrowUp) => on_first_line(),
                Key::Named(NamedKey::ArrowDown) => on_last_line(),
                // What opens under the point, or writing in the draft.
                Key::Named(NamedKey::Enter) => true,
                _ => false,
            };
            if !leaves || editor.waiting() {
                match editor.normal_key(key) {
                    NormalKey::Insert => {
                        mode.set(Mode::Insert);
                        editor.focus();
                        return Keyed::Handled;
                    }
                    NormalKey::Handled => return Keyed::Handled,
                    NormalKey::Passed => {}
                    NormalKey::Select => {
                        frame.ask(Prompt::select_within(move |text| {
                            let mut editor = editor;
                            editor.select_within(text)
                        }));
                        return Keyed::Handled;
                    }
                }
            } else if key.key() != Key::Character("g".into()) {
                // Off the draft, its selection goes, as a text's does
                // when the cursor leaves it.
                let caret = editor.caret();
                editor.select(caret, caret);
            }
        }
        // The reader first: a key it waits on, such as the letter after
        // `f`, is its own even when it is `i` or `a`.
        if reader.key(key) == Keyed::Handled {
            return Keyed::Handled;
        }
        match key.key() {
            Key::Character(c) if !ctrl && !alt && (c == "i" || c == "r" || c == "a") => {}
            // From a message, the draft's other writing keys write at its
            // end as `i` does (`chat.Draft` edit).
            Key::Character(c) if !ctrl && !alt && matches!(c.as_str(), "A" | "I" | "o" | "O") => {
                reader.leave();
                let end = editor.text().len();
                editor.select(end, end);
                return match editor.normal_key(key) {
                    NormalKey::Insert => {
                        mode.set(Mode::Insert);
                        editor.focus();
                        Keyed::Handled
                    }
                    NormalKey::Handled => Keyed::Handled,
                    // `s` is none of these keys.
                    NormalKey::Passed | NormalKey::Select => Keyed::Passed,
                };
            }
            Key::Named(NamedKey::Enter) => {
                // Anywhere nothing opens, `enter` writes in the draft.
                if open_under() {
                    return Keyed::Handled;
                }
            }
            _ => return Keyed::Passed,
        }
        reader.leave();
        mode.set(Mode::Insert);
        let end = editor.text().len();
        editor.select(end, end);
        editor.focus();
        Keyed::Handled
    };

    // In `NOR` an island takes only the keys that act on what holds its
    // focus (`island_key`); every other key is the thread's, even while
    // the island's element has the window's focus after a click.
    let keys = move |key: &KeyboardData, now: Mode| -> Keyed {
        if now == Mode::Normal && picker.key(key) {
            return Keyed::Handled;
        }
        if now == Mode::Normal && !reader.pending() {
            let held = *islands.held.peek();
            if let Some(island) = held
                && let Some(action) = island_key(island.focused_now(), &key.key(), key.modifiers())
            {
                match action {
                    IslandKey::Press => island.press(),
                    IslandKey::Type => {
                        let mut mode = mode;
                        mode.set(Mode::Insert);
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
            .card(|| CardHere::Itself)
            .commands(move || {
                let message = under();
                let target = match &message {
                    Some((_, words, _)) => words.clone(),
                    None => "no message here".to_owned(),
                };
                let mut commands = vec![
                    Command::new(&REPLY_PRIVATELY, move |frame, _, _| {
                        if !reply_privately() {
                            frame.echo(format!("{}: no message here", REPLY_PRIVATELY.name));
                        }
                    })
                    .keys("alt-r")
                    .target(Target::Shown(target))
                    .here(),
                ];
                if message.is_some() {
                    commands.push(
                        Command::new(&QUOTE_MESSAGE, move |_, _, _| reader.quote())
                            .keys(">")
                            .here(),
                    );
                }
                // A message other than the one the thread opens with can
                // open a tangent of its own.
                if let Some((tangent, _, _)) = message.filter(|(message, _, _)| *message != id) {
                    commands.push(
                        Command::new(&FORK_THREAD, move |frame, _, _| {
                            commands::fork(frame, mailbox, tangent)
                        })
                        .here(),
                    );
                }
                if mailbox.peek().has_refused_reply(id) {
                    commands.push(
                        Command::new(&WRITE_REPLY_AGAIN, move |frame, _, _| {
                            commands::write_reply_again(frame, mailbox, id, editor)
                        })
                        .here(),
                    );
                }
                if !mailbox.peek().draft(id).trim().is_empty() {
                    commands.push(
                        Command::new(&SEND_MESSAGE, move |_, _, _| send())
                            .keys("ctrl-enter")
                            .here(),
                    );
                }
                if what_opens().is_some() {
                    commands.push(
                        Command::new(&OPEN_UNDER_CURSOR, move |_, _, _| {
                            open_under();
                        })
                        .keys("enter")
                        .here(),
                    );
                }
                commands
            })
            .point(move || under().map(|(message, _, _)| message.address()))
            .selecting(move || reader.extending())
            .draft(move || {
                Some(mailbox.peek().draft(id).to_owned()).filter(|draft| !draft.is_empty())
            })
    });

    // A tap on a reply writes in it. One callback for every message, so a
    // message whose words did not change is not drawn again.
    let edit = use_callback(move |(message, note): (ThreadId, NoteId)| {
        if let Some(typing) = typed_notes {
            tail.open(frame, typing, mode, message, Some(note));
        }
    });
    // Every private reply, by its message, in one walk of the notes as
    // the marks change: not one walk per message, nor one per move of the
    // point.
    let all_replies = use_shown_memo(move || -> listing::Replies {
        let attention = frame.attention();
        let attention = attention.read();
        attention
            .marks
            .replies()
            .into_iter()
            // Replies are written about messages, each its own thread.
            .filter_map(|(about, under)| {
                let about = ThreadId::from_address(about)?;
                let under = under
                    .into_iter()
                    .filter_map(|(address, held)| {
                        Some(Reply {
                            note: NoteId::from_address(address)?,
                            when: held.written_ms.map_or_else(|| "now".to_owned(), when),
                            body: held
                                .body
                                .as_deref()
                                .unwrap_or_default()
                                .trim_end()
                                .to_owned(),
                        })
                    })
                    .collect::<Vec<_>>();
                Some((about, under))
            })
            .collect::<HashMap<_, _>>()
            .into()
    });
    // Only the messages near the view are in the page; the reader reaches
    // the rest through the model. A reply being written is the editor's,
    // not a region. The regions are kept, and follow what changed.
    let regions = use_hook(|| Rc::new(RefCell::new(listing::Regions::default())));
    let items = use_memo({
        let regions = regions.clone();
        move || {
            let opened = opened.read();
            let empty = view::Messages::default();
            let shown = opened.as_ref().map_or(&empty, |(_, shown, _)| shown);
            let written = (*private.read()).map(|open| open.note);
            let mut regions = regions.borrow_mut();
            regions.follow(shown, &all_replies.read(), written);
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
    // Whether the point is off the mail, on the draft: a move of the
    // point draws the thread again only when this changes.
    let off_the_mail = use_memo(move || reader.point().is_none());
    // Its name, read apart: mail that moves only its messages draws the
    // window's items again, not the thread around them.
    let name = use_memo(move || opened.read().as_ref().map(|(name, _, _)| name.clone()));
    let Some(name) = name() else {
        let words = if mailbox.read().is_read() {
            "no such thread"
        } else {
            "reading the mail…"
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
    // Writing in the draft or a private reply, not in an island.
    let typing = (here.mode)() == Mode::Insert && !in_island();
    let project = project.read().clone();
    let open = *private.read();
    let writing = move |message: &Shown| {
        open.filter(|open| message.id == Some(open.under))
            .map(|open| Writing {
                note: open.note,
                editor: private_editor,
            })
    };
    rsx! {
        style { {rho_gui_content::CSS} }
        div { class: "chat-thread",
            // The draft stays at the top while the mail scrolls below it;
            // scrolled, it is stuck there under one canopy with the
            // heading (`design.Draft`, stuck).
            div { class: if stuck { "canopy stuck" } else { "canopy" },
                div { class: "sheet",
                    Editor {
                        editor,
                        // Writing a private reply, the caret is there; in
                        // `NOR` it shows where the point is on the draft.
                        caret: open.is_none() && (typing || on_draft),
                        class: match (typing, on_draft) {
                            (true, _) => "draft here",
                            (false, true) => "draft here reading",
                            (false, false) => "draft",
                        },
                    }
                    if stuck && news() {
                        div { class: "news", "↑ new" }
                    }
                }
            }
            Heading { title: name, class: if open.is_some() { "slanted" } else { "" },
                if let Some(project) = project {
                    span { class: "quiet", "{project}" }
                }
                for (marker, tone) in markers() {
                    span { class: "marker {tone}", "{marker}" }
                }
            }
            div {
                class: "scroll",
                onmounted: move |event: MountedEvent| {
                    reader.scroller(event.data());
                    scroller.set(Some(event.data()));
                },
                onscroll: move |event: ScrollEvent| {
                    window.scrolled(event.scroll_top());
                    reader.scrolled(event.scroll_top());
                },
                onresize: move |event: Event<ResizeData>| {
                    if let Ok(size) = event.get_content_box_size() {
                        window.viewed(size.height);
                    }
                },
                div { class: "sheet",
                    // Below the draft, the mail newest first, as rho-gui
                    // reads a thread; what other systems show in the
                    // thread, such as a push to approve, first.
                    Insets { address: address.clone() }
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
                                rsx! {
                                    MessageView {
                                        shown: message.clone(),
                                        replies: replies_of(&all_replies.peek(), message),
                                        writing: writing(message),
                                        edit,
                                    }
                                }
                            },
                        }
                    }
                }
            }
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

/// The thread's page markers, each once and in rho-gui's order: `muted`;
/// `snoozed until …` while a snooze holds it back; what its card is an
/// exception for, `approve push` or a stop, in the attention colour; and the
/// page's own: a push or fetch that waits in it, muted or not, in the attention
/// colour, or else what its work is doing, `working` or `stopped by you`.
fn markers(
    facts: rho_dealer::facts::Facts<'_>,
    card: Option<CardKind>,
    asking: Option<&'static str>,
    work: Option<&'static str>,
    now: &Zoned,
) -> Vec<(String, &'static str)> {
    let mut markers = Vec::new();
    if facts.muted() {
        markers.push(("muted".to_owned(), "quiet"));
    }
    if let Some(snoozed) = snoozed(facts.snooze(), now) {
        markers.push((snoozed, "quiet"));
    }
    match card {
        Some(CardKind::Approve(what)) => markers.push((format!("approve {what}"), "attention")),
        Some(CardKind::Stop(word)) => markers.push((word.to_owned(), "attention")),
        _ => {}
    }
    // The page's own marker, muted or not: a request that waits in it, or
    // else what its work is doing.
    let page = match asking {
        Some(action) => Some((format!("approve {action}"), "attention")),
        None => work.map(|words| (words.to_owned(), "quiet")),
    };
    if let Some(page) = page
        && markers.iter().all(|(marker, _)| *marker != page.0)
    {
        markers.push(page);
    }
    markers
}

/// `snoozed until …` while a snooze holds the thread back
/// (`deal.Verdict.snooze`), on the user's clock; nothing once it is over.
fn snoozed(snooze: Option<Snooze>, now: &Zoned) -> Option<String> {
    let snooze = snooze.filter(|snooze| snooze.until > now.timestamp())?;
    let until = snooze.until.to_zoned(now.time_zone().clone());
    Some(format!("snoozed {}", until_said(&until, now)))
}

#[component]
fn MessageView(
    shown: Rc<Shown>,
    replies: Vec<Reply>,
    writing: Option<Writing>,
    edit: EventHandler<(ThreadId, NoteId)>,
) -> Element {
    let reader = use_context::<Reader>();
    let here = use_here();
    let frame = use_frame();
    let mut slow = use_signal(|| false);
    let sending = shown.standing == Standing::Sending;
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
            div { class: "words",
                Words { text: shown.text.clone(), images: shown.images.clone(), region: shown.key.clone() }
            }
            match &shown.standing {
                Standing::Logged | Standing::Sending => rsx! {},
                Standing::TakenBack => rsx! { div { class: "quiet", "· taken back" } },
                Standing::Refused(reason) => rsx! { div { class: "failed", "not sent · {reason}" } },
            }
        }
        if let Some(flashes::Flash { agent, earlier: Some(earlier) }) = shown.flash {
            flashes::EarlierLine { agent, earlier }
        }
        for reply in replies.iter().filter(|reply| writing.is_none_or(|writing| writing.note != reply.note)) {
            div {
                key: "{reply.note.0}",
                class: "private",
                onmounted: {
                    let region = reply_region(reply.note);
                    move |event: MountedEvent| reader.region(region.clone(), event.data())
                },
                onclick: {
                    let note = reply.note;
                    let message = shown.id;
                    move |_| {
                        if let Some(message) = message {
                            edit.call((message, note));
                        }
                    }
                },
                div { "{reply.head()}" }
                div { class: "private-words", "{reply.body}" }
            }
        }
        if let Some(Writing { note, editor }) = writing {
            div { key: "{note.0}", class: "private",
                div { "🔒 you · now" }
                div { "{PRIVATE_SEPARATOR}" }
                Editor { editor, caret: true, class: "private-editor" }
            }
        }
        if let Some(tangent) = &shown.tangent {
            TangentLine { message: shown.key.clone(), tangent: tangent.clone() }
        }
    }
}

/// The quiet line under a message a tangent starts at, as rho-gui drew
/// it; `enter` on it opens the tangent.
#[component]
fn TangentLine(message: String, tangent: Tangent) -> Element {
    let reader = use_context::<Reader>();
    let region = tangent_region(&message);
    let line = tangent_line(&tangent);
    rsx! {
        div {
            class: "tangent",
            onmounted: move |event: MountedEvent| reader.region(region.clone(), event.data()),
            "{line}"
        }
    }
}

/// What the line under a message a tangent starts at reads.
fn tangent_line(tangent: &Tangent) -> String {
    let noun = if tangent.messages == 1 {
        "message"
    } else {
        "messages"
    };
    let when = when(tangent.newest.0 as i64);
    format!(
        "↳ 1 tangent · {} · {} {noun} · {when}",
        tangent.name, tangent.messages
    )
}

/// A message's words as the content renderer gives them: prose as HTML,
/// and each `html` block as an island of its own. Its own component, so
/// moving the cursor over the message does not render the words again.
#[component]
fn Words(text: String, images: Vec<Attached>, region: String) -> Element {
    let parts = render_message(&text, &images).parts;
    let OpenQuotes(open) = use_context::<OpenQuotes>();
    let point = point_at(use_context::<Reader>(), use_here().mode, region.clone());
    // Each part opens its quotes by their place in the whole message.
    let mut quotes = 0;
    let parts: Vec<Part> = parts
        .into_iter()
        .map(|part| match part {
            Part::Html(html) => {
                let (html, count) = open_quotes(&html, quotes, |index| {
                    open.read().contains(&(region.clone(), index))
                });
                quotes += count;
                Part::Html(html)
            }
            island => island,
        })
        .collect();
    rsx! {
        for part in parts {
            match part {
                Part::Html(html) => rsx! {
                    div { class: "part rho-message", onmousedown: point.clone(), dangerous_inner_html: html }
                },
                Part::Island(block) => rsx! { Mock { block } },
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

/// `html` with each quote opened that `is_open` says, counting the quotes
/// from `first`; and how many quotes it has.
fn open_quotes(html: &str, first: usize, is_open: impl Fn(usize) -> bool) -> (String, usize) {
    let folded = format!(r#"<div class="{QUOTE}">"#);
    let opened = format!(r#"<div class="{QUOTE} open">"#);
    let mut out = String::with_capacity(html.len());
    let mut count = 0;
    let mut rest = html;
    while let Some(at) = rest.find(&folded) {
        out.push_str(&rest[..at]);
        out.push_str(match is_open(first + count) {
            true => &opened,
            false => &folded,
        });
        count += 1;
        rest = &rest[at + folded.len()..];
    }
    out.push_str(rest);
    (out, count)
}

/// A press of the main button on a message's words puts the point on
/// the letter under it, in `NOR`.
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

/// The thread's islands, as the keys see them.
#[derive(Clone, Copy)]
struct Islands {
    /// An island's element holds the window's focus.
    focused: Signal<bool>,
    /// The island the reader last pressed in: `enter`, `i`, `a` and
    /// `escape` in `NOR` act on what holds its focus (`island_key`).
    held: Signal<Option<IslandHandle>>,
}

/// An `html` block, run sandboxed off the window's thread. A press in it,
/// by a click or a pick, leaves the keys with the thread in `NOR`; only a
/// field takes them, in `INS`, until `escape`.
#[component]
fn Mock(block: HtmlBlock) -> Element {
    let island = use_island(move || block.clone());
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
        if before != Some(island) {
            if let Some(before) = before {
                before.blur();
            }
            held.set(Some(island));
        }
        if island.focused_now() == Some(TargetAction::Focus) {
            mode.set(Mode::Insert);
            island.take_keys();
        }
    });
    // Typing ends when the island's focus leaves its field, as `tab` onto
    // a button does.
    use_effect(move || {
        let typing = island.focused() == Some(TargetAction::Focus);
        if !typing && in_island() && mode() == Mode::Insert && *held.peek() == Some(island) {
            mode.set(Mode::Normal);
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

impl Tail {
    /// Opens a private reply under `message` to write in: `note`, or the
    /// newest the message has, or a new note about it.
    fn open(
        self,
        frame: Frame,
        typing: Signal<Typing>,
        mut mode: Signal<Mode>,
        message: ThreadId,
        note: Option<NoteId>,
    ) {
        let Self {
            mut open,
            mut editor,
            mut synced,
        } = self;
        if open.peek().is_some() {
            return;
        }
        let about = message.address();
        let held = note.or_else(|| {
            let attention = frame.attention();
            let attention = attention.peek();
            private_reply(&attention.marks, &about)
        });
        let note = held.unwrap_or_else(|| {
            let note = NoteId(uuid::Uuid::new_v4());
            frame.say(new_note_marks(note, Some(&about)));
            note
        });
        let text = {
            let attention = frame.attention();
            let attention = attention.peek();
            typing.peek().text(&attention.marks, note).to_owned()
        };
        synced.set(text.clone());
        editor.set_text(&text);
        editor.select(text.len(), text.len());
        open.set(Some(Private {
            note,
            under: message,
        }));
        mode.set(Mode::Insert);
        editor.focus();
    }
}

/// The user typed `text` into `note`: written once they stop.
fn typed(frame: Frame, mut typing: Signal<Typing>, note: NoteId, text: String) {
    let edit = typing.write().typed(note, text);
    // The timer is made on the runtime: the window's thread has no reactor.
    let sleep = frame
        .runtime()
        .spawn(async { tokio::time::sleep(WRITE_AFTER).await });
    // At the root, so it is written even if the thread is gone by then.
    dioxus_vdom::spawn_forever(async move {
        let _ = sleep.await;
        let attention = frame.attention();
        let write = typing
            .write()
            .write_after(&attention.peek().marks, note, edit);
        if let Some(write) = write {
            frame.say(vec![write]);
        }
    });
}

/// Writes what was typed into `note`, if anything.
fn save(frame: Frame, mut typing: Signal<Typing>, note: NoteId) {
    if !typing.peek().typing(note) {
        return;
    }
    let attention = frame.attention();
    let write = typing.write().write(&attention.peek().marks, note);
    if let Some(write) = write {
        frame.say(vec![write]);
    }
}

/// A time on the user's clock as a thread says it: the hour today, the
/// day in front of it otherwise.
fn when(at_ms: i64) -> String {
    let Ok(at) = jiff::Timestamp::from_millisecond(at_ms) else {
        return String::new();
    };
    let now = jiff::Zoned::now();
    let at = at.to_zoned(now.time_zone().clone());
    match at.date() == now.date() {
        true => at.strftime("%H:%M").to_string(),
        false => at.strftime("%a %-d %b %H:%M").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_opens_by_its_place_in_the_whole_message() {
        let html = r#"<p>a</p><div class="rho-quote">1</div><div class="rho-quote">2</div>"#;
        // This part's quotes are the message's third and fourth.
        let (opened, count) = open_quotes(html, 2, |index| index == 3);
        assert_eq!(count, 2);
        assert_eq!(
            opened,
            r#"<p>a</p><div class="rho-quote">1</div><div class="rho-quote open">2</div>"#
        );
    }

    /// The page's own marker is said once: a push waiting in the thread is
    /// both its card and its page marker. A card that only waits says
    /// nothing; what the work is doing is said after the card's word.
    #[test]
    fn each_marker_is_said_once_in_its_order() {
        let now = Zoned::now();
        let none = rho_dealer::facts::Facts(&[]);
        let said = |card, asking, work| -> Vec<String> {
            markers(none, card, asking, work, &now)
                .into_iter()
                .map(|(marker, _)| marker)
                .collect()
        };
        assert_eq!(
            said(
                Some(CardKind::Approve("push")),
                Some("push"),
                Some("working")
            ),
            ["approve push"]
        );
        assert_eq!(
            said(Some(CardKind::Stop("failed")), None, Some("working")),
            ["failed", "working"]
        );
        assert_eq!(
            said(Some(CardKind::Waits), None, None),
            Vec::<String>::new()
        );
    }

    /// A thread whose agent cannot reach its model says `stuck` in its
    /// title row, quietly, as its host's work says it: there is no stop
    /// mail, so no card's word comes before it.
    #[test]
    fn a_stuck_thread_says_so_quietly_in_its_title_row() {
        let thread = rho_agent_types::MessageId(rho_agent_types::ChatSeq(3));
        let mut chat = rho_chat::HostChat::default();
        chat.set_work(vec![(thread, rho_agent_types::ThreadWork::Stuck)]);
        let work = chat.work(thread).map(|work| work.words());
        assert_eq!(
            markers(
                rho_dealer::facts::Facts(&[]),
                None,
                None,
                work,
                &Zoned::now()
            ),
            [("stuck".to_owned(), "quiet")]
        );
    }

    #[test]
    fn a_snooze_is_a_marker_until_it_ends() {
        use jiff::tz::TimeZone;
        let tz = TimeZone::fixed(jiff::tz::offset(2));
        let now = jiff::civil::date(2026, 11, 29)
            .at(10, 0, 0, 0)
            .to_zoned(tz.clone())
            .unwrap();
        let at = |day: i8, hour: i8, minute: i8| {
            jiff::civil::date(2026, 11, day)
                .at(hour, minute, 0, 0)
                .to_zoned(tz.clone())
                .unwrap()
        };
        let snooze = |until: &Zoned| {
            Some(Snooze {
                set: at(29, 9, 0),
                until: until.timestamp(),
            })
        };
        assert_eq!(
            snoozed(snooze(&at(29, 15, 30)), &now).as_deref(),
            Some("snoozed until 15:30")
        );
        assert_eq!(
            snoozed(snooze(&at(30, 9, 0)), &now).as_deref(),
            Some("snoozed until Mon 30 Nov 09:00")
        );
        // Over, or ending this minute: the thread is back.
        assert_eq!(snoozed(snooze(&at(29, 9, 59)), &now), None);
        assert_eq!(snoozed(snooze(&now), &now), None);
        assert_eq!(snoozed(None, &now), None);
    }
}
