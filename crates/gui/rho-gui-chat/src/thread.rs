//! `thread:<endpoint>/<message>`: one thread as rho-gui reads it, the
//! draft at the top and the mail under it, newest first.
//!
//! The cursor starts on the draft; `j`/`k` move it a message at a time,
//! `g` back to the draft and `G` to the oldest message. `i`, `a`, `r` or
//! `enter` write in the draft (`INS`), where `ctrl-enter` sends and
//! `escape` gives the keys back. On a message with a web link, `enter`
//! opens the link as a page instead, asking which when there are several.
//!
//! A long message can be laid out as a strip of columns read sideways
//! ([`STRIP`]); that is a later change to rho's look, so it is off.
//!
//! Each message is a component of its own whose props are what it shows
//! and whether the cursor is on it, so a move draws the two messages it
//! changes and no other.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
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
use rho_gui_editor::{Editor, Height, Options, use_editor};
use rho_gui_frame::{
    Answer, Behaviour, CardHere, Frame, Insets, Keyed, Mode, Prompt, ScreenProps, use_frame,
    use_here, use_screen,
};

use crate::view::{self, Shown, Standing};
use crate::{deliver, use_mailbox};

/// A message whose words are taller than this is read as a strip: about
/// twenty rows.
const STRIP_FROM: f64 = 20.0 * 24.0;

/// Whether a message taller than [`STRIP_FROM`] reads as a strip of
/// columns. Off until rho's look takes it.
const STRIP: bool = false;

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
/// The page system's command that opens a web address.
const OPEN_PAGE: &str = "open page";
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
    // The project it is in, beside its name.
    let project = use_memo(move || {
        let mailbox = mailbox.read();
        let parent = mailbox.chat(id.host)?.message(id.message)?.parent?;
        mailbox.project_address(ThreadId {
            host: id.host,
            message: parent,
        })
    });
    // The message the cursor is on, newest first; `None` on the draft at
    // the top, where a thread opens.
    let cursor = use_signal(|| None::<usize>);
    // The draft, as the mailbox keeps it; every change is written back.
    let editor = use_editor(move || Options::new(mailbox.peek().draft(id), Height::Content));
    use_effect(move || {
        let text = editor.text();
        if mailbox.peek().draft(id) != text {
            let mut mailbox = mailbox;
            mailbox.write().set_draft(id, text);
        }
    });
    let handles = use_context_provider(Handles::default);
    let here = use_here();
    let mode = here.mode;

    // The message under the cursor, as an index into reading order.
    let selected = move || {
        let count = opened
            .peek()
            .as_ref()
            .map_or(0, |(_, shown, _)| shown.len());
        cursor()
            .filter(|_| count > 0)
            .map(|at| count - 1 - at.min(count - 1))
    };
    let keys = {
        let handles = handles.clone();
        move |key: &KeyboardData, now: Mode| -> Keyed {
            let (mut mailbox, mut cursor, mut editor, mut mode) = (mailbox, cursor, editor, mode);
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
                        editor.set_text("");
                        cursor.set(None);
                        mode.set(Mode::Normal);
                    }
                    return Keyed::Handled;
                }
                // Typed on straight after `i`, before the draft has the
                // keyboard.
                if editor.type_ahead(key) {
                    return Keyed::Handled;
                }
                return Keyed::Passed;
            }
            let count = opened
                .peek()
                .as_ref()
                .map_or(0, |(_, shown, _)| shown.len());
            // Rows top down: the draft, then the messages newest first.
            let row = cursor().map_or(0, |at| at + 1);
            let step = match key.key() {
                Key::Character(c) if !ctrl && c == "j" => Some(Step::By(1)),
                Key::Character(c) if !ctrl && c == "k" => Some(Step::By(-1)),
                Key::Named(NamedKey::ArrowDown) => Some(Step::By(1)),
                Key::Named(NamedKey::ArrowUp) => Some(Step::By(-1)),
                // `gg` in rho-gui: the draft.
                Key::Character(c) if !ctrl && c == "g" => Some(Step::First),
                // The oldest message.
                Key::Character(c) if c == "G" => Some(Step::Last),
                Key::Named(NamedKey::Home) => Some(Step::First),
                Key::Named(NamedKey::End) => Some(Step::Last),
                _ => None,
            };
            if let Some(step) = step {
                if let Some(to) = step.apply(row, count + 1) {
                    cursor.set(to.checked_sub(1));
                    let item = match to.checked_sub(1) {
                        None => handles.get(DRAFT),
                        Some(at) => opened
                            .peek()
                            .as_ref()
                            .and_then(|(_, shown, _)| handles.get(&shown[count - 1 - at].key)),
                    };
                    if let (Some(scroller), Some(item)) = (handles.get(SCROLLER), item) {
                        spawn(reveal(scroller, item));
                    }
                }
                return Keyed::Handled;
            }
            match key.key() {
                Key::Character(c) if !ctrl && (c == "i" || c == "r" || c == "a") => {}
                Key::Named(NamedKey::Enter) => {
                    // A link in the message opens as a page; without one,
                    // `enter` writes in the draft.
                    let text = selected().and_then(|at| {
                        opened
                            .peek()
                            .as_ref()
                            .and_then(|(_, shown, _)| Some(shown.get(at)?.text.clone()))
                    });
                    let text = text.unwrap_or_default();
                    let mut found: Vec<String> = Vec::new();
                    for link in links(&text) {
                        let link = &text[link];
                        // `[url](url)` names one link twice.
                        if !found.iter().any(|seen| seen == link) {
                            found.push(link.to_owned());
                        }
                    }
                    if !found.is_empty() {
                        open_link(frame, found);
                        return Keyed::Handled;
                    }
                }
                _ => return Keyed::Passed,
            }
            cursor.set(None);
            mode.set(Mode::Insert);
            let end = editor.text().len();
            editor.select(end, end);
            editor.focus();
            if let Some(scroller) = handles.get(SCROLLER) {
                spawn(to_top(scroller));
            }
            Keyed::Handled
        }
    };

    use_screen(move || {
        Behaviour::new()
            .keys(keys)
            .card(|| CardHere::Itself)
            .point(move || {
                let at = selected()?;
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
    let at = selected();
    let typing = (here.mode)() == Mode::Insert;
    let project = project.read().clone();
    rsx! {
        div { class: "chat-thread",
            div { class: "top-left sheet-aligned",
                span { class: "heading", "{name}" }
                if let Some(project) = project {
                    span { class: "quiet", "{project}" }
                }
            }
            div {
                class: "scroll",
                onmounted: {
                    let handles = handles.clone();
                    move |event: MountedEvent| handles.keep(SCROLLER.to_owned(), event.data())
                },
                div { class: "sheet",
                    Insets { address: address.clone() }
                    // The draft above the mail, newest first, as rho-gui
                    // reads a thread.
                    div {
                        onmounted: {
                            let handles = handles.clone();
                            move |event: MountedEvent| handles.keep(DRAFT.to_owned(), event.data())
                        },
                        Editor {
                            editor,
                            caret: typing,
                            class: if typing || cursor().is_none() { "draft here" } else { "draft" },
                        }
                    }
                    div { class: "messages",
                        for (index, message) in shown.iter().enumerate().rev() {
                            MessageView {
                                key: "{message.key}",
                                shown: message.clone(),
                                selected: Some(index) == at && !typing,
                            }
                        }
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
                        && STRIP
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
                Part::Html(html) => rsx! { div { class: "part", dangerous_inner_html: html } },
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

/// Scrolls `scroller` back to its top, where the draft is.
async fn to_top(scroller: Rc<MountedData>) {
    let Ok(offset) = scroller.get_scroll_offset().await else {
        return;
    };
    let _ = scroller
        .scroll(PixelsVector2D::new(offset.x, 0.0), ScrollBehavior::Instant)
        .await;
}

/// Opens a link as a page with the page system's `open page`; of several,
/// asks which.
fn open_link(frame: Frame, mut found: Vec<String>) {
    if found.len() == 1 {
        return frame.run_named(OPEN_PAGE, found.pop());
    }
    frame.ask(Prompt::new(
        "open link:",
        move |line| {
            let needle = line.trim().to_lowercase();
            found
                .iter()
                .filter(|link| link.to_lowercase().contains(&needle))
                .map(|link| Answer {
                    text: link.clone(),
                    word: String::new(),
                    keys: String::new(),
                    key: link.clone(),
                })
                .collect()
        },
        |frame, _, answer| {
            if let Some(answer) = answer {
                frame.run_named(OPEN_PAGE, Some(answer.key));
            }
        },
    ));
}

/// Where `text` holds a web link: each `http://` or `https://` up to the
/// next space, without the punctuation that closes a sentence around it.
fn links(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(offset) = text[at..].find("http") {
        let start = at + offset;
        let rest = &text[start..];
        let scheme = ["https://", "http://"]
            .into_iter()
            .find(|scheme| rest.starts_with(scheme));
        let word_start = text[..start]
            .chars()
            .next_back()
            .is_none_or(|before| !before.is_alphanumeric());
        let Some(scheme) = scheme.filter(|_| word_start) else {
            at = start + "http".len();
            continue;
        };
        let length = rest
            .find(|character: char| {
                character.is_whitespace() || character == '<' || character == '>'
            })
            .unwrap_or(rest.len());
        let link = rest[..length]
            .trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '"', ')', ']', '}']);
        if link.len() > scheme.len() {
            found.push(start..start + link.len());
        }
        at = start + length.max(scheme.len());
    }
    found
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

#[cfg(test)]
mod tests {
    use super::links;

    #[test]
    fn a_link_runs_to_the_space_without_the_sentence_around_it() {
        let text = "see https://github.com/o/r/pull/7. and (http://a.b/c?d=1), not xhttps://no or https:// alone";
        let found: Vec<&str> = links(text).into_iter().map(|link| &text[link]).collect();
        assert_eq!(found, ["https://github.com/o/r/pull/7", "http://a.b/c?d=1"]);
        // A link that ends the text, and two on one line.
        let text = "https://x.y/a https://x.y/b";
        let found: Vec<&str> = links(text).into_iter().map(|link| &text[link]).collect();
        assert_eq!(found, ["https://x.y/a", "https://x.y/b"]);
        // A markdown link gives its target.
        let text = "[the PR](https://x.y/pr/9).";
        let found: Vec<&str> = links(text).into_iter().map(|link| &text[link]).collect();
        assert_eq!(found, ["https://x.y/pr/9"]);
    }
}
