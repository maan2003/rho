//! A thread's canvas (`chat.Canvas`): the page the thread's agent drew,
//! shown as a pane on the thread's strip, a sideways step from its chat.
//! It runs as a mock does, sandboxed off the window's thread
//! ([`rho_gui_content::use_island`]), but fills its pane as a page does a
//! window and scrolls itself, so a page can lay itself out in the pane's
//! height, such as a strip of columns scrolled sideways. Its source lives
//! on the host, which serves the latest by thread; the log names each
//! version ([`rho_chat::ThreadCanvas`]). While it is in view, the keys
//! the frame passes on in `NOR` go to the page.

use dioxus_native::prelude::*;
use rho_chat::ThreadId;
use rho_chat::protocol::{CanvasOf, CanvasSource};
use rho_dealer::{Address, Addressed};
use rho_gui_content::{AgentMessage, Island, MessageImages, MockBlock, use_island};
use rho_gui_frame::{Behaviour, Keyed, ScreenProps, use_screen, use_shown_effect, use_shown_memo};

use crate::use_mailbox;

/// `canvas:<thread>`: the canvas of a host's thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CanvasId {
    pub thread: ThreadId,
}

impl CanvasId {
    pub const KIND: &str = "canvas";
}

impl Addressed for CanvasId {
    const KIND: &'static str = Self::KIND;

    fn rest(&self) -> String {
        self.thread.key()
    }

    fn from_rest(rest: &str) -> Option<Self> {
        ThreadId::parse(rest).map(|thread| Self { thread })
    }
}

/// The canvas's pane: its source asked of the host for the version the
/// log names, then run as a mock as wide as the pane.
#[allow(non_snake_case)]
pub fn CanvasScreen(ScreenProps { address }: ScreenProps) -> Element {
    let id = CanvasId::from_address(&address).expect("the system opens only canvas addresses here");
    // The page scrolls itself, sideways too, and reads the keys the
    // frame passes on in `NOR`, as a page in a browser reads them.
    use_screen(|| Behaviour::new().keeps_wheel().keys(|_, _| Keyed::Passed));
    let mailbox = use_mailbox();
    // The version the log names now; hidden, it waits.
    let named = use_shown_memo(move || {
        let mailbox = mailbox.read();
        mailbox.chat(id.thread.host)?.canvas(id.thread.message)
    });
    let mut source = use_signal(|| None::<Result<CanvasSource, String>>);
    use_effect(move || {
        let Some(canvas) = named() else {
            return;
        };
        if matches!(&*source.peek(), Some(Ok(held)) if held.version == canvas.version) {
            return;
        }
        let call = mailbox.peek().call(
            id.thread.host,
            CanvasOf {
                thread: id.thread.message,
            },
        );
        let Some(call) = call else {
            source.set(Some(Err("its host is away".to_owned())));
            return;
        };
        spawn(async move {
            source.set(Some(match call.await {
                Ok(Some(held)) => Ok(held),
                Ok(None) => Err("the host has no canvas for this thread".to_owned()),
                Err(error) => Err(format!("{error:#}")),
            }));
        });
    });
    let held = source.read();
    match &*held {
        None => rsx! { div { class: "canvas canvas-note", "canvas: reading…" } },
        Some(Err(why)) => rsx! { div { class: "canvas canvas-note", "canvas: {why}" } },
        Some(Ok(held)) => {
            let block = MockBlock {
                source: held.source.clone(),
                images: MessageImages {
                    attached: Vec::new(),
                    agent: Some(AgentMessage {
                        host: id.thread.host,
                        agent: held.agent,
                        message: id.thread.message,
                        version: held.version,
                    }),
                },
            };
            // Keyed in a list, as a key works only there: a new version
            // ends the one that ran and starts its source afresh.
            let version = held.version.0;
            rsx! {
                div { class: "canvas",
                    for version in [version] {
                        LiveCanvas { key: "{version}", block: block.clone() }
                    }
                }
            }
        }
    }
}

/// One version of the canvas, running, filling the pane: it scrolls
/// itself. Nothing it sends goes anywhere yet.
#[component]
fn LiveCanvas(block: MockBlock) -> Element {
    let island = use_island(move || block.clone(), || None);
    // While the canvas is in view its element holds the window's focus, so
    // the keys the screen passes reach the page.
    use_shown_effect(move || {
        if island.mounted() {
            island.take_keys();
        }
    });
    rsx! { Island { island, fills: true } }
}

/// The canvas address of `thread`.
pub fn address_of(thread: ThreadId) -> Address {
    CanvasId { thread }.address()
}
