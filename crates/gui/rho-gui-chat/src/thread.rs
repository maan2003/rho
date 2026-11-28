//! `thread:<endpoint>/<message>`: one thread top to bottom, the draft at
//! the bottom.
//!
//! The cursor is on a message (`j`/`k`, `g`/`G`); on the newest one it
//! follows what comes next. `i`, `r` or `enter` write in the draft
//! (`INS`), where `ctrl-enter` sends and `escape` gives the keys back.
//! A message taller than [`STRIP_FROM`] is laid out as a strip of
//! columns read sideways: `l` and `h` move the strip under the cursor one
//! column on or back.
//!
//! Each message is a component of its own whose props are what it shows
//! and whether the cursor is on it, so a move draws the two messages it
//! changes and no other.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use dioxus_native::prelude::dioxus_html::geometry::PixelsVector2D;
use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::*;
use rho_agents_client::AgentMap;
use rho_chat::ThreadId;
use rho_dealer::Addressed as _;
use rho_dealer::facts::Seen;
use rho_gui_content::{HtmlBlock, Island, Part, render_message, use_island};
use rho_gui_frame::{
    Behaviour, CardHere, Insets, Keyed, Mode, ScreenProps, use_frame, use_here, use_screen,
};

use crate::view::{self, Shown, Standing};
use crate::{deliver, use_mailbox};

/// A message whose words are taller than this is read as a strip: about
/// twenty rows.
const STRIP_FROM: f64 = 20.0 * 24.0;

/// One column of a strip and the gap after it: how far `l` and `h` move.
const COLUMN: f64 = 520.0 + 32.0;

/// How long a reply reads as sent before it turns quiet, while the host
/// does not have it yet (`design.slow send`).
const SLOW_SEND: Duration = Duration::from_secs(2);

/// Mounted elements by name: each message under its key, its words under
/// `words-<key>`, the scrolling column and the draft.
#[derive(Clone, Default)]
struct Handles(Rc<RefCell<HashMap<String, Rc<MountedData>>>>);

impl Handles {
    fn keep(&self, name: String, element: Rc<MountedData>) {
        self.0.borrow_mut().insert(name, element);
    }

    fn get(&self, name: &str) -> Option<Rc<MountedData>> {
        self.0.borrow().get(name).cloned()
    }
}

const SCROLLER: &str = "scroller";
const DRAFT: &str = "draft";

/// The `thread:` screen.
#[allow(non_snake_case)]
pub fn Thread(ScreenProps { address }: ScreenProps) -> Element {
    let id = ThreadId::from_address(&address).expect("the system opens only thread addresses here");
    let mailbox = use_mailbox();
    // What the agents system calls each agent; a window without that
    // system names them by their codes, as for a host not attached.
    let frame = use_frame();
    let agents = use_hook(move || frame.published::<Signal<AgentMap>>());
    let opened = use_memo(move || {
        let mailbox = mailbox.read();
        match agents {
            Some(agents) => {
                let agents = agents.read();
                view::thread(&mailbox, id, &|host, agent| {
                    agents
                        .participant(host, agent)
                        .map(|participant| (participant.code, participant.label))
                })
            }
            None => view::thread(&mailbox, id, &|_, _| None),
        }
    });
    // Past the end: on the newest message, following what comes.
    let cursor = use_signal(|| usize::MAX);
    // Bumped on each send: the draft starts again, empty.
    let generation = use_signal(|| 0u64);
    let handles = use_context_provider(Handles::default);
    let here = use_here();
    let mut mode = here.mode;

    let selected = move || {
        let count = opened
            .peek()
            .as_ref()
            .map_or(0, |(_, shown, _)| shown.len());
        cursor().min(count.saturating_sub(1))
    };
    let keys = {
        let handles = handles.clone();
        move |key: &KeyboardData, now: Mode| -> Keyed {
            let (mut mailbox, mut cursor, mut generation, mut mode) =
                (mailbox, cursor, generation, mode);
            let ctrl = key.modifiers().contains(Modifiers::CONTROL);
            if now == Mode::Insert {
                if key.key() == Key::Named(NamedKey::Enter) && ctrl {
                    let text = mailbox.peek().draft(id).trim().to_owned();
                    if !text.is_empty() {
                        let through = opened.peek().as_ref().map_or(0, |(_, _, through)| *through);
                        let delivery = mailbox.write().reply(id, text, Some(Seen::Topic(through)));
                        if let Some(delivery) = delivery {
                            deliver(mailbox, delivery);
                        }
                        generation += 1;
                        cursor.set(usize::MAX);
                        mode.set(Mode::Normal);
                    }
                    return Keyed::Handled;
                }
                return Keyed::Passed;
            }
            let count = opened
                .peek()
                .as_ref()
                .map_or(0, |(_, shown, _)| shown.len());
            let key_of = |at: usize| {
                opened
                    .peek()
                    .as_ref()
                    .and_then(|(_, shown, _)| shown.get(at).map(|shown| shown.key.clone()))
            };
            let step = match key.key() {
                Key::Character(c) if !ctrl && c == "j" => Some(Step::By(1)),
                Key::Character(c) if !ctrl && c == "k" => Some(Step::By(-1)),
                Key::Named(NamedKey::ArrowDown) => Some(Step::By(1)),
                Key::Named(NamedKey::ArrowUp) => Some(Step::By(-1)),
                Key::Character(c) if !ctrl && c == "g" => Some(Step::First),
                Key::Character(c) if c == "G" => Some(Step::Last),
                Key::Named(NamedKey::Home) => Some(Step::First),
                Key::Named(NamedKey::End) => Some(Step::Last),
                _ => None,
            };
            if let Some(step) = step {
                if let Some(at) = step.apply(selected(), count) {
                    // On the newest message the cursor follows what comes.
                    cursor.set(if at + 1 == count { usize::MAX } else { at });
                    if let (Some(scroller), Some(item)) = (
                        handles.get(SCROLLER),
                        key_of(at).and_then(|key| handles.get(&key)),
                    ) {
                        spawn(reveal(scroller, item));
                    }
                }
                return Keyed::Handled;
            }
            match key.key() {
                Key::Character(c) if !ctrl && (c == "i" || c == "r") => {}
                Key::Named(NamedKey::Enter) => {}
                Key::Character(c) if !ctrl && (c == "l" || c == "h") => {
                    let by = if c == "l" { COLUMN } else { -COLUMN };
                    if let Some(words) =
                        key_of(selected()).and_then(|key| handles.get(&format!("words-{key}")))
                    {
                        spawn(slide(words, by));
                    }
                    return Keyed::Handled;
                }
                _ => return Keyed::Passed,
            }
            mode.set(Mode::Insert);
            if let Some(draft) = handles.get(DRAFT) {
                spawn(async move {
                    let _ = draft.set_focus(true).await;
                });
            }
            Keyed::Handled
        }
    };
    use_screen(move || {
        Behaviour::new()
            .keys(keys)
            .card(|| CardHere::Itself)
            .point(move || {
                let at = selected();
                opened
                    .peek()
                    .as_ref()
                    .and_then(|(_, shown, _)| shown.get(at).and_then(|shown| shown.id))
                    .map(|message| message.address())
            })
            .draft(move || {
                Some(mailbox.peek().draft(id).to_owned()).filter(|draft| !draft.is_empty())
            })
    });

    let opened = opened.read();
    let Some((name, shown, _)) = opened.as_ref() else {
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
    let at = cursor().min(shown.len().saturating_sub(1));
    let typing = (here.mode)() == Mode::Insert;
    let initial = mailbox.peek().draft(id).to_owned();
    let draft_key = format!("{id}-{}", generation());
    rsx! {
        style { {rho_gui_content::CSS} }
        div { class: "chat-thread",
            div { class: "top-left", span { class: "heading", "{name}" } }
            div {
                class: "scroll",
                onmounted: {
                    let handles = handles.clone();
                    move |event: MountedEvent| handles.keep(SCROLLER.to_owned(), event.data())
                },
                div { class: "sheet",
                    Insets { address: address.clone() }
                    div {
                        class: "messages",
                        // Laid out again: just opened, or a message came.
                        // Following the newest, the end stays in view.
                        onresize: {
                            let handles = handles.clone();
                            move |_| {
                                if cursor() == usize::MAX && let Some(scroller) = handles.get(SCROLLER) {
                                    spawn(to_bottom(scroller));
                                }
                            }
                        },
                        for (index, message) in shown.iter().enumerate() {
                            MessageView {
                                key: "{message.key}",
                                shown: message.clone(),
                                selected: index == at && !typing,
                            }
                        }
                    }
                    textarea {
                        key: "{draft_key}",
                        class: if typing { "draft writing" } else { "draft" },
                        rows: "3",
                        value: "{initial}",
                        onmounted: {
                            let handles = handles.clone();
                            move |event: MountedEvent| handles.keep(DRAFT.to_owned(), event.data())
                        },
                        onfocus: move |_| mode.set(Mode::Insert),
                        oninput: move |event: FormEvent| {
                            let mut mailbox = mailbox;
                            mailbox.write().set_draft(id, event.value());
                        },
                    }
                }
            }
        }
    }
}

#[component]
fn MessageView(shown: Shown, selected: bool) -> Element {
    let handles = use_context::<Handles>();
    let frame = use_frame();
    let mut strip = use_signal(|| false);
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
        (shown.mine, " mine"),
        (shown.system, " system"),
        (selected, " selected"),
        (sending && slow(), " slow"),
        (strip(), " has-strip"),
    ] {
        if on {
            class.push_str(word);
        }
    }
    let key = shown.key.clone();
    let words = format!("words-{key}");
    rsx! {
        div {
            class,
            onmounted: {
                let handles = handles.clone();
                move |event: MountedEvent| handles.keep(key.clone(), event.data())
            },
            if let Some(voice) = &shown.voice {
                div { class: "voice", "{voice}" }
            }
            div {
                class: if strip() { "words strip" } else { "words" },
                onmounted: {
                    let handles = handles.clone();
                    move |event: MountedEvent| handles.keep(words.clone(), event.data())
                },
                onresize: move |event: Event<ResizeData>| {
                    if let Ok(size) = event.get_border_box_size()
                        && size.height > STRIP_FROM
                        && !strip()
                    {
                        strip.set(true);
                    }
                },
                Words { text: shown.text.clone() }
            }
            match &shown.standing {
                Standing::Logged | Standing::Sending => rsx! {},
                Standing::Edited => rsx! { div { class: "quiet", "· edited" } },
                Standing::TakenBack => rsx! { div { class: "quiet", "· taken back" } },
                Standing::Refused(reason) => rsx! { div { class: "failed", "not sent · {reason}" } },
            }
        }
    }
}

/// A message's words as the content renderer gives them: prose as HTML,
/// and each `html` block as an island of its own. Its own component, so
/// moving the cursor over the message does not render the words again.
#[component]
fn Words(text: String) -> Element {
    let parts = render_message(&text).parts;
    rsx! {
        for part in parts {
            match part {
                Part::Html(html) => rsx! { div { class: "part rho-message", dangerous_inner_html: html } },
                Part::Island(block) => rsx! { Mock { block } },
            }
        }
    }
}

/// An `html` block, run sandboxed off the window's thread.
#[component]
fn Mock(block: HtmlBlock) -> Element {
    let island = use_island(move || block.clone());
    rsx! { Island { island } }
}

/// Scrolls `scroller` the least that shows all of `item`, as
/// `scrollIntoView({block: "nearest"})` would.
async fn reveal(scroller: Rc<MountedData>, item: Rc<MountedData>) {
    let (Ok(view), Ok(item), Ok(offset)) = (
        scroller.get_client_rect().await,
        item.get_client_rect().await,
        scroller.get_scroll_offset().await,
    ) else {
        return;
    };
    let top = item.min_y() - view.min_y() + offset.y;
    let bottom = top + item.height();
    let y = if top < offset.y || item.height() > view.height() {
        top
    } else if bottom > offset.y + view.height() {
        bottom - view.height()
    } else {
        return;
    };
    let _ = scroller
        .scroll(PixelsVector2D::new(offset.x, y), ScrollBehavior::Instant)
        .await;
}

/// Scrolls `scroller` to the end of its content.
async fn to_bottom(scroller: Rc<MountedData>) {
    let (Ok(size), Ok(offset)) = (
        scroller.get_scroll_size().await,
        scroller.get_scroll_offset().await,
    ) else {
        return;
    };
    let _ = scroller
        .scroll(
            PixelsVector2D::new(offset.x, size.height),
            ScrollBehavior::Instant,
        )
        .await;
}

/// Moves a strip sideways by `by`.
async fn slide(strip: Rc<MountedData>, by: f64) {
    let Ok(offset) = strip.get_scroll_offset().await else {
        return;
    };
    let _ = strip
        .scroll(
            PixelsVector2D::new((offset.x + by).max(0.0), offset.y),
            ScrollBehavior::Instant,
        )
        .await;
}

/// A cursor move among the messages.
enum Step {
    By(isize),
    First,
    Last,
}

impl Step {
    fn apply(&self, at: usize, len: usize) -> Option<usize> {
        let last = len.checked_sub(1)?;
        let at = at.min(last);
        Some(match self {
            Self::By(step) => at.saturating_add_signed(*step).min(last),
            Self::First => 0,
            Self::Last => last,
        })
    }
}
