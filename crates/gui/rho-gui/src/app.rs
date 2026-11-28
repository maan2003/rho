//! The window: the thread list, one thread with its draft, and the hosts'
//! status line. Every action is a key; nothing needs the mouse.
//!
//! Two places hold the keyboard. The page (`.shell`) takes the moving
//! keys: `j`/`k` or the arrows move the cursor, `g`/`G` jump to the ends,
//! `Enter` opens, `Escape` goes back. In a thread, `i` (or `Enter`) puts
//! the keyboard in the draft, where `Ctrl+Enter` sends and `Escape` gives
//! the keyboard back to the page.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dioxus_native::prelude::dioxus_html::geometry::PixelsVector2D;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_agent_hosts::HostEvent;
use rho_chat::ThreadId;
use rho_chat::mailbox::Delivery;
use rho_chat::stream::MailEvent;

use crate::content::render_message;
use crate::shell::Shell;
use crate::view::{self, Standing};

/// What `main` hands the window: the shell and the events that drive it.
pub struct Start {
    pub shell: Shell,
    pub host_events: futures::channel::mpsc::UnboundedReceiver<HostEvent>,
    pub mail_events: futures::channel::mpsc::UnboundedReceiver<MailEvent>,
}

thread_local! {
    /// Set by `main` before the window opens, taken once by [`app`]: the
    /// window runs on the thread that launched it.
    pub static START: RefCell<Option<Start>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Threads,
    Thread(ThreadId),
}

/// Which element holds the keyboard.
#[derive(Clone, Copy, PartialEq)]
enum Keys {
    Page,
    Draft,
}

/// Mounted elements the keys move to, by the name the view gave them.
type Handles = Rc<RefCell<HashMap<String, Rc<MountedData>>>>;

pub fn app() -> Element {
    let mut shell = use_hook(|| {
        let start = START
            .with(|start| start.borrow_mut().take())
            .expect("main sets the start before the window opens");
        let shell = Signal::new(start.shell);
        spawn(pump(shell, start.host_events, start.mail_events));
        shell
    });
    let mut screen = use_signal(|| Screen::Threads);
    let mut keys = use_signal(|| Keys::Page);
    let mut cursor = use_signal(|| 0usize);
    // Opening a thread puts the cursor on its newest message.
    let mut message_cursor = use_signal(|| usize::MAX);
    // Bumped on each send: the draft starts again, empty.
    let mut draft_generation = use_signal(|| 0u64);
    let handles: Handles = use_hook(Rc::default);
    let page: Rc<RefCell<Option<Rc<MountedData>>>> = use_hook(Rc::default);
    let draft: Rc<RefCell<Option<Rc<MountedData>>>> = use_hook(Rc::default);

    // Read again only when the mail changes, not on every key.
    let rows = use_memo(move || view::threads(&shell.read().mailbox));
    let opened = use_memo(move || match screen() {
        Screen::Thread(id) => view::thread(&shell.read().mailbox, id).map(|shown| (id, shown)),
        Screen::Threads => None,
    });
    let rows = rows.read().clone();
    let opened = opened.read().clone();
    let status = shell.read().status_line();

    let focus = |target: &Rc<RefCell<Option<Rc<MountedData>>>>| {
        if let Some(element) = target.borrow().clone() {
            spawn(async move {
                let _ = element.set_focus(true).await;
            });
        }
    };
    let reveal = {
        let handles = handles.clone();
        move |name: String| {
            let handles = handles.borrow();
            if let (Some(scroller), Some(item)) = (handles.get(SCROLLER), handles.get(&name)) {
                spawn(reveal(scroller.clone(), item.clone()));
            }
        }
    };

    let row_count = rows.len();
    let message_count = opened.as_ref().map_or(0, |(_, (_, shown))| shown.len());
    let selected_message = message_cursor().min(message_count.saturating_sub(1));
    let page_keys = {
        let rows = rows.clone();
        let draft = draft.clone();
        let reveal = reveal.clone();
        let message_keys: Vec<String> = opened
            .as_ref()
            .map(|(_, (_, shown))| shown.iter().map(|shown| shown.key.clone()).collect())
            .unwrap_or_default();
        move |event: KeyboardEvent| {
            println!("KEY {:?}", event.key());
            if keys() != Keys::Page {
                return;
            }
            let key = event.key();
            let modifiers = event.modifiers();
            if modifiers.ctrl() || modifiers.alt() || modifiers.meta() {
                return;
            }
            let step = match &key {
                Key::Character(c) if c == "j" => Move::By(1),
                Key::Named(NamedKey::ArrowDown) => Move::By(1),
                Key::Character(c) if c == "k" => Move::By(-1),
                Key::Named(NamedKey::ArrowUp) => Move::By(-1),
                Key::Character(c) if c == "g" => Move::First,
                Key::Character(c) if c == "G" => Move::Last,
                Key::Named(NamedKey::Home) => Move::First,
                Key::Named(NamedKey::End) => Move::Last,
                _ => Move::None,
            };
            match screen() {
                Screen::Threads => {
                    if let Some(at) = step.apply(cursor(), row_count) {
                        event.prevent_default();
                        cursor.set(at);
                        reveal(format!("row-{at}"));
                        return;
                    }
                    let open = matches!(&key, Key::Named(NamedKey::Enter))
                        || matches!(&key, Key::Character(c) if c == "l");
                    if open && let Some(row) = rows.get(cursor().min(row_count.saturating_sub(1))) {
                        event.prevent_default();
                        message_cursor.set(usize::MAX);
                        screen.set(Screen::Thread(row.id));
                    }
                }
                Screen::Thread(_) => {
                    if let Some(at) = step.apply(selected_message, message_count) {
                        event.prevent_default();
                        // On the newest message the cursor follows what
                        // comes next.
                        message_cursor.set(if at + 1 == message_count {
                            usize::MAX
                        } else {
                            at
                        });
                        if let Some(name) = message_keys.get(at) {
                            reveal(name.clone());
                        }
                        return;
                    }
                    match &key {
                        Key::Character(c) if c == "i" || c == "r" => {}
                        Key::Named(NamedKey::Enter) => {}
                        Key::Named(NamedKey::Escape) => {
                            event.prevent_default();
                            screen.set(Screen::Threads);
                            return;
                        }
                        Key::Character(c) if c == "h" || c == "q" => {
                            event.prevent_default();
                            screen.set(Screen::Threads);
                            return;
                        }
                        _ => return,
                    }
                    event.prevent_default();
                    keys.set(Keys::Draft);
                    focus(&draft);
                }
            }
        }
    };

    let body = match &opened {
        None => {
            let selected = cursor().min(row_count.saturating_sub(1));
            rsx! {
                header { class: "head",
                    span { class: "title", "threads" }
                    span { class: "hint", "j/k move · enter opens" }
                }
                div { class: "scroll", id: "threads",
                    onmounted: {
                        let handles = handles.clone();
                        move |event: MountedEvent| {
                            handles.borrow_mut().insert(SCROLLER.to_owned(), event.data());
                        }
                    },
                    if rows.is_empty() {
                        div { class: "empty", "No threads yet." }
                    }
                    for (index, row) in rows.iter().enumerate() {
                        div {
                            key: "{row.id}",
                            class: if index == selected { "row selected" } else { "row" },
                            onmounted: {
                                let handles = handles.clone();
                                move |event: MountedEvent| {
                                    handles.borrow_mut().insert(format!("row-{index}"), event.data());
                                }
                            },
                            span { class: "name", "{row.name}" }
                            span { class: "meta",
                                "{row.project}"
                                if let Some(work) = row.work {
                                    " · {work.words()}"
                                }
                                " · {when(row.latest)}"
                            }
                        }
                    }
                }
            }
        }
        Some((id, (name, shown))) => {
            let id = *id;
            let generation = draft_generation();
            let initial = shell.read().mailbox.draft(id).to_owned();
            rsx! {
                header { class: "head",
                    span { class: "title", "{name}" }
                    span { class: "hint",
                        if keys() == Keys::Draft {
                            "ctrl+enter sends · esc leaves the draft"
                        } else {
                            "j/k move · i writes · esc back"
                        }
                    }
                }
                div { class: "scroll", id: "thread",
                    onmounted: {
                        let handles = handles.clone();
                        move |event: MountedEvent| {
                            handles.borrow_mut().insert(SCROLLER.to_owned(), event.data());
                        }
                    },
                    div {
                        class: "messages",
                        // Laid out again: a thread just opened, or a
                        // message came. With the cursor on the newest
                        // message, the newest stays in view by the draft.
                        onresize: {
                            let handles = handles.clone();
                            move |_| {
                                if message_cursor() != usize::MAX {
                                    return;
                                }
                                if let Some(scroller) = handles.borrow().get(SCROLLER).cloned() {
                                    spawn(to_bottom(scroller));
                                }
                            }
                        },
                    for (index, message) in shown.iter().enumerate() {
                        div {
                            key: "{message.key}",
                            class: match (message.mine, index == selected_message && keys() == Keys::Page) {
                                (true, true) => "message mine selected",
                                (true, false) => "message mine",
                                (false, true) => "message selected",
                                (false, false) => "message",
                            },
                            onmounted: {
                                let handles = handles.clone();
                                let name = message.key.clone();
                                move |event: MountedEvent| {
                                    handles.borrow_mut().insert(name.clone(), event.data());
                                }
                            },
                            div { class: "from",
                                span { class: "author", "{message.author}" }
                                span { class: "time", "{when(message.at)}" }
                                match &message.standing {
                                    Standing::Logged => rsx! {},
                                    Standing::Edited => rsx! { span { class: "note", "edited" } },
                                    Standing::TakenBack => rsx! { span { class: "note", "taken back" } },
                                    Standing::Sending => rsx! { span { class: "note", "sending" } },
                                    Standing::Refused(reason) => rsx! { span { class: "note refused", "not sent · {reason}" } },
                                }
                            }
                            div {
                                class: "body",
                                dangerous_inner_html: render_message(&message.text).html,
                            }
                        }
                    }
                    }
                }
                div { class: "draft",
                    textarea {
                        key: "{id}-{generation}",
                        class: if keys() == Keys::Draft { "writing" } else { "" },
                        rows: "3",
                        placeholder: "Reply…",
                        value: "{initial}",
                        onmounted: {
                            let draft = draft.clone();
                            move |event: MountedEvent| {
                                *draft.borrow_mut() = Some(event.data());
                            }
                        },
                        onfocus: move |_| keys.set(Keys::Draft),
                        oninput: move |event: FormEvent| {
                            shell.write().mailbox.set_draft(id, event.value());
                        },
                        onkeydown: {
                            let page = page.clone();
                            move |event: KeyboardEvent| {
                                event.stop_propagation();
                                let key = event.key();
                                if key == Key::Named(NamedKey::Escape) {
                                    event.prevent_default();
                                    keys.set(Keys::Page);
                                    focus(&page);
                                } else if key == Key::Named(NamedKey::Enter) && event.modifiers().ctrl() {
                                    event.prevent_default();
                                    let text = shell.read().mailbox.draft(id).trim().to_owned();
                                    if text.is_empty() {
                                        return;
                                    }
                                    let delivery = shell.write().mailbox.reply(id, text, None);
                                    if let Some(delivery) = delivery {
                                        deliver(shell, delivery);
                                    }
                                    draft_generation += 1;
                                    message_cursor.set(usize::MAX);
                                    keys.set(Keys::Page);
                                    focus(&page);
                                }
                            }
                        },
                    }
                }
            }
        }
    };

    rsx! {
        style { {CSS} }
        div {
            class: "shell",
            tabindex: "0",
            onmounted: {
                let page = page.clone();
                move |event: MountedEvent| {
                    let element = event.data();
                    *page.borrow_mut() = Some(element.clone());
                    spawn(async move {
                        let _ = element.set_focus(true).await;
                    });
                }
            },
            onkeydown: page_keys,
            {body}
            footer { class: "status", "{status}" }
        }
    }
}

/// The name the scrolling list of the screen in view is mounted under.
const SCROLLER: &str = "scroller";

/// Scrolls `scroller` the least that shows all of `item`, as
/// `scrollIntoView({block: "nearest"})` would. Blitz's own
/// `scroll_into_view` moves only the viewport, not the list.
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
    let y = if top < offset.y {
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

/// A cursor move the page's keys ask for.
enum Move {
    None,
    By(isize),
    First,
    Last,
}

impl Move {
    /// Where the cursor goes among `len` items from `at`, or `None` when
    /// this is not a move.
    fn apply(&self, at: usize, len: usize) -> Option<usize> {
        let last = len.checked_sub(1)?;
        let at = at.min(last);
        Some(match self {
            Self::None => return None,
            Self::By(step) => at.saturating_add_signed(*step).min(last),
            Self::First => 0,
            Self::Last => last,
        })
    }
}

/// Hands every host's events to the shell, and sends what they free.
async fn pump(
    mut shell: Signal<Shell>,
    host_events: futures::channel::mpsc::UnboundedReceiver<HostEvent>,
    mail_events: futures::channel::mpsc::UnboundedReceiver<MailEvent>,
) {
    enum Heard {
        Host(HostEvent),
        Mail(MailEvent),
    }
    let mut events =
        futures::stream::select(host_events.map(Heard::Host), mail_events.map(Heard::Mail));
    while let Some(event) = events.next().await {
        let delivery = match event {
            Heard::Host(event) => {
                shell.write().host_event(event);
                None
            }
            Heard::Mail(event) => shell.write().mailbox.heard(event),
        };
        if let Some(delivery) = delivery {
            deliver(shell, delivery);
        }
    }
}

/// Waits for a post's answer and hands it back, then sends the next.
fn deliver(mut shell: Signal<Shell>, delivery: Delivery) {
    spawn(async move {
        let Delivery { endpoint, answer } = delivery;
        let answer = answer.await;
        let next = shell.write().mailbox.delivered(endpoint, answer);
        if let Some(next) = next {
            deliver(shell, next);
        }
    });
}

/// When something was written, in the user's time zone: the time today,
/// the day and time otherwise.
fn when(at: rho_agent_types::UnixMs) -> String {
    let Ok(at) = jiff::Timestamp::from_millisecond(at.0 as i64) else {
        return String::new();
    };
    let zone = jiff::tz::TimeZone::system();
    let at = at.to_zoned(zone.clone());
    let today = jiff::Timestamp::now().to_zoned(zone).date();
    if at.date() == today {
        at.strftime("%H:%M").to_string()
    } else {
        at.strftime("%b %-d %H:%M").to_string()
    }
}

const CSS: &str = include_str!("shell.css");

#[cfg(test)]
mod tests {
    use super::Move;

    #[test]
    fn the_cursor_stays_among_the_items() {
        assert_eq!(Move::By(1).apply(0, 3), Some(1));
        assert_eq!(Move::By(1).apply(2, 3), Some(2), "not past the last");
        assert_eq!(Move::By(-1).apply(0, 3), Some(0), "not before the first");
        // Opening a thread puts the cursor past the end: it reads as the
        // newest message, and moving up from there is one above it.
        assert_eq!(Move::By(-1).apply(usize::MAX, 3), Some(1));
        assert_eq!(Move::Last.apply(0, 3), Some(2));
        assert_eq!(Move::First.apply(2, 3), Some(0));
        assert_eq!(Move::By(1).apply(0, 0), None, "nothing to move among");
        assert_eq!(Move::None.apply(0, 3), None);
    }
}
