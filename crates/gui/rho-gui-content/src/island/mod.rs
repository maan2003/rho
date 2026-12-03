//! `jsx` blocks as islands (mocks): each runs in a Blitz document of its
//! own, so its script reaches only its own DOM, never the thread's. Its
//! JSX is lowered to a classic script first ([`jsx`]), with Preact, its
//! hooks and `rho` in scope. That document
//! lives on a worker thread ([`spawn_island`]); the window draws the last
//! frame the worker sent and never waits on it. The [`Island`] component
//! puts it in the page.
//!
//! # Sandbox
//!
//! - **No network, no files but its images and fonts.** The document's base URL
//!   is [`ISLAND_BASE_URL`], and it has no navigation provider: link clicks
//!   load nothing. Its net provider serves only the files its agent names
//!   ([`IslandNet`]): an `<img src>` or `@font-face` `src` path names a file as
//!   the agent that wrote the mock sees it, relative to its working directory
//!   or absolute, which the host reads and hands over as a fresh PNG or, for a
//!   TTF or OTF font, as it is ([`crate::images`]). A font is the island's own:
//!   its document's fonts are a copy of the window's. Nothing else loads: no
//!   stylesheet or network URL, and in a message no agent on a host wrote, no
//!   file. Its [`IslandFetcher`] refuses every URL but the scripts it runs:
//!   Preact 10.29.4 and its hooks (UMD builds defining the globals `preact` and
//!   `preactHooks`), which this crate ships, and the mock's own. `fetch()` and
//!   `import` of anything else reject with a `TypeError`.
//! - **CPU.** What bounds the time is the worker: when one job (running
//!   scripts, an event, a timer) takes longer than [`ISLAND_TIME_LIMIT`], the
//!   whole island is stopped, timers and all (`chat.Mock`: `mock stopped: busy
//!   for more than 2 s`). Its watchdog sets the engine's interrupt flag, the
//!   script throws at its next loop iteration or call, and the worker's thread
//!   ends. Native code that never calls back into script, such as one regular
//!   expression match, runs to its end first. Boa counts no loop iterations: a
//!   limit on them would cut a busy handler short silently, long before the
//!   watchdog, and leave the island running. It keeps its default recursion
//!   depth (512) and VM stack limits; a script past one stops with an
//!   uncatchable `RuntimeLimitError`, reported through
//!   [`ScriptDocument::take_js_errors`].
//! - **Memory.** Boa holds a script to [`HEAP_LIMIT`] of garbage collected
//!   boxes, past which it throws as at the recursion limit. Array elements and
//!   string characters live outside those boxes and are not counted.
//! - **No shell.** The document gets no shell provider, so file dialogs,
//!   clipboard reads and writes, cursor and window calls do nothing.
//!
//! # Talking back
//!
//! An island's script says something to the agent that wrote it with
//! `rho.send(value)`, from a click handler or a timer alike: `value` goes
//! as its JSON text ([`MockPayload`]), and that is all an island can send.
//! It names no thread, agent or verb; the screen that shows the island
//! decides where its words go, or drops them for an island in a message
//! no agent of the thread wrote ([`use_island`]). A runaway script is
//! held to [`TALK_BURST`] events at once and [`TALK_PER_SECOND`] after
//! that: the newest event past the rate waits for it, and the worker drops
//! the older ones, and anything that is not one JSON value of at most
//! [`MOCK_PAYLOAD_LIMIT`] bytes. Each event says whether the reader had
//! acted in the island before it was sent ([`MockCause`]): a script that
//! sends as it loads sends again each time the island starts, and the host
//! gives such an event to the agent only once.
//!
//! # Lifetime
//!
//! An island runs while its component is in the page, and its worker ends
//! when the component goes ([`use_island`]): a screen that keeps an island
//! only while it is in view stops its script when it leaves.
//!
//! # Look
//!
//! An island reads as part of the thread: it starts from rho's background
//! and text colours, the user's font at the editor text size, one reading
//! rhythm row per line, no body margin, and form controls and tables in
//! those colours and that type ([`IslandLook`]). These are user-agent
//! rules, so any rule of the island's own wins.
//!
//! # Keys
//!
//! An island is used without a mouse through hint labels, as in
//! rho-browser. [`island_targets`] finds every target a reader can act on.
//! A screen's [`Picker`](crate::Picker) labels the targets in view across
//! its page and all its islands
//! ([`hint_labels`](crate::hints::hint_labels)), and each island draws its
//! own. When the reader types a label, the picker activates the
//! target ([`IslandHandle::activate`]).
//! Targets are, in document order:
//!
//! - focusable elements: links with `href`, buttons, form controls, `summary`,
//!   and anything with `tabindex` of 0 or more;
//! - elements with a `click`, `mousedown`, `mouseup`, `pointerdown`,
//!   `pointerup` or `dblclick` listener, set by script (Preact attaches one to
//!   each element it gives a handler) or by an attribute such as `onclick`;
//! - elements with an ARIA widget `role` (`button`, `link`, `checkbox`, `tab`,
//!   `menuitem`, `option`, `switch`, `radio`).
//!
//! A text field, text area or `select` takes focus, so the reader's next
//! keys type into it; every other target is focused if it can be and
//! clicked. Once something in the island has focus, Tab and Shift-Tab move
//! through its focusable elements in document order, past the last back
//! to the first (Blitz's own key handling): the island is a document of
//! its own, so they never leave it. Leaving the island (Escape) is the
//! app's key.

mod component;
pub mod jsx;
mod worker;

use std::collections::HashSet;
use std::sync::Arc;

use blitz_dom::{
    BaseDocument, Document as _, DocumentConfig, FontContext, NodeId, UserAgentStylesheet,
};
use blitz_traits::events::{DomEvent, EventDispatchSource};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_vibey_script::{FetchError, ScriptDocument, ScriptFetcher};
pub use component::{Island, IslandHandle, IslandProps, Said, use_island};
use keyboard_types::{Key, Modifiers, NamedKey};
pub use rho_chat::protocol::{MOCK_PAYLOAD_LIMIT, MockCause, MockPayload};
use url::Url;
pub use worker::{
    ISLAND_TIME_LIMIT, IslandControl, IslandFrame, IslandUpdate, IslandUpdates, TALK_BURST,
    TALK_PER_SECOND, spawn_island,
};

use crate::images::{Images, MessageImages};

/// One `jsx` block from a message: a mock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockBlock {
    /// The block's text as the agent wrote it: a module body in JSX
    /// ([`jsx::compile`]).
    pub source: String,
    /// The images its message shows, which are all its `<img>`s draw.
    pub images: MessageImages,
}

/// What an island takes from the window it is drawn in: the fonts the
/// window lays text out with, and the look its document starts from. The
/// app provides one as a Dioxus context; [`use_island`] requires it.
#[derive(Clone)]
pub struct IslandLook {
    fonts: FontContext,
    sheet: UserAgentStylesheet,
}

impl IslandLook {
    /// `fonts` and the user's `family` and `weight` are the window's;
    /// `tokens` are rho's design tokens as CSS custom properties on
    /// `:root` (`rho_gui_frame::Theme::tokens`), the colours, text size and row
    /// the look is built from.
    pub fn new(fonts: FontContext, family: &str, weight: u16, tokens: &str) -> Self {
        let family = family.replace(['"', '\\'], "");
        let css = format!(
            "{tokens}\n\
             html {{ background: var(--reading-surface); color: var(--reading-text); \
             font-family: \"{family}\", \"Rho Font\", sans-serif; font-weight: {weight}; \
             font-size: var(--editor-text); line-height: var(--row); }}\n\
             body {{ margin: 0; }}\n\
             {CONTROLS}"
        );
        Self {
            fonts,
            sheet: UserAgentStylesheet::parse(&css),
        }
    }
}

/// Form controls and tables in the thread's colours and type, where the
/// island does not style them itself.
const CONTROLS: &str = "\
    button, input, select, textarea { font-family: inherit; font-size: inherit; \
      font-weight: inherit; line-height: inherit; color: var(--title); \
      border: 1px solid var(--quiet); border-radius: 0; }\n\
    button, input[type=button], input[type=submit], input[type=reset] { \
      background: var(--seam); padding: 0 8px; }\n\
    input, select, textarea { background: var(--command-strip); padding: 0 6px; }\n\
    input[type=checkbox], input[type=radio] { padding: 0; }\n\
    input:focus, textarea:focus, select:focus, button:focus { \
      outline: 2px solid var(--marked); }\n\
    table { border-collapse: collapse; }\n\
    th, td { padding: 0 16px 0 0; text-align: start; vertical-align: top; }\n\
    th { color: var(--title); border-bottom: 1px solid var(--seam); }\n";

/// The URL every island document lives at. A path relative to it, such
/// as `out/a.png`, resolves under [`RELATIVE`], so an island's net tells
/// it from an absolute one (`/tmp/a.png`); the scripts it runs are at the
/// root (`/mock.js`).
pub const ISLAND_BASE_URL: &str = "rho-island:///__rel__/";

/// Where a relative path resolves, under [`ISLAND_BASE_URL`].
const RELATIVE: &str = "/__rel__/";

/// What an island's document loads besides its scripts: the images and
/// fonts its agent names by path, in an `<img src>` or an `@font-face`
/// `src`, from [`Images`]. Every other request fails. Each file that
/// arrives calls `loaded`.
struct IslandNet {
    images: Images,
    shows: MessageImages,
    loaded: Arc<dyn Fn() + Send + Sync>,
}

impl NetProvider for IslandNet {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.as_str().to_owned();
        let handler = Box::new(Loaded {
            handler,
            loaded: self.loaded.clone(),
        });
        match island_path(&request.url) {
            Some(path) => self.shows.fetch(&self.images, &path, url, handler),
            None => handler.error(
                url,
                "a mock loads only images and fonts, by their path".into(),
            ),
        }
    }
}

/// A document's handler that says when what it was handed is in the
/// document's queue, for the worker to take it in.
struct Loaded {
    handler: Box<dyn NetHandler>,
    loaded: Arc<dyn Fn() + Send + Sync>,
}

impl NetHandler for Loaded {
    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        self.handler.bytes(resolved_url, bytes);
        (self.loaded)();
    }

    fn error(self: Box<Self>, url: String, error: String) {
        self.handler.error(url, error);
    }
}

/// The file `url`, resolved against [`ISLAND_BASE_URL`], names: absolute,
/// or relative to the agent's working directory. `None` for a URL no path
/// in the island makes: another scheme, a host, a query.
fn island_path(url: &Url) -> Option<String> {
    if url.scheme() != "rho-island"
        || url.host_str().is_some_and(|host| !host.is_empty())
        || url.query().is_some()
    {
        return None;
    }
    let path = percent_encoding::percent_decode_str(url.path())
        .decode_utf8()
        .ok()?;
    match path.strip_prefix(RELATIVE) {
        Some("") => None,
        Some(relative) => Some(relative.to_owned()),
        None => Some(path.into_owned()),
    }
}

/// Boa's heap limit for island scripts, in bytes of garbage collected boxes
/// on the island's thread. Best effort: Boa counts each box, not storage it
/// owns, so an array's elements and a string's characters escape it, and
/// garbage not collected yet counts until it is. A script past it throws,
/// as at the recursion limit.
pub const HEAP_LIMIT: usize = 64 << 20;

const PREACT: &str = include_str!("../../assets/preact/preact.min.js");
const PREACT_HOOKS: &str = include_str!("../../assets/preact/hooks.umd.js");

/// `rho.send(value)`, the one way out of an island: its JSON text goes to
/// the embedder's message channel, which the worker reads after each job.
const TALK: &str = "globalThis.rho = Object.freeze({ send(value) { \
    const text = JSON.stringify(value); \
    if (text === undefined) throw new TypeError('rho.send takes a value JSON can write'); \
    __blitz_send_message(text); } });";

/// What a mock finds in scope beside `rho`: Preact's names and every hook.
/// They are properties of the global object, so a mock's own declaration
/// of one of the names shadows it.
pub const PRELUDE: &str = "Object.assign(globalThis, { h: preact.h, \
    Fragment: preact.Fragment, render: preact.render, Component: preact.Component, \
    createContext: preact.createContext, createRef: preact.createRef }, preactHooks);";

/// Serves what an island runs, and refuses every other URL: Preact
/// (`preact.js`), its hooks (`preact-hooks.js`) and the mock's own script
/// (`mock.js`, [`jsx::compile`]). Served, a script runs under its own
/// name, which an error it throws gives.
pub struct IslandFetcher {
    mock: String,
}

impl ScriptFetcher for IslandFetcher {
    fn fetch(&self, url: &Url) -> Result<String, FetchError> {
        if url.scheme() != "rho-island" {
            return Err(FetchError::Forbidden(url.clone()));
        }
        match url.path() {
            "/preact.js" => Ok(PREACT.to_owned()),
            "/preact-hooks.js" => Ok(PREACT_HOOKS.to_owned()),
            "/mock.js" => Ok(self.mock.clone()),
            _ => Err(FetchError::Forbidden(url.clone())),
        }
    }
}

/// Builds the sandboxed document an island runs in, in `look`, or says why
/// its source is no script ([`jsx::compile`]). Its images come from
/// `images` ([`IslandNet`]), and `loaded` is called, on any thread, each
/// time one arrives, for the document to take in its next resolve.
/// `config` carries what the app decides (the viewport); the sandbox
/// replaces its base URL and its net, navigation and shell providers, and
/// `look` its fonts and user-agent sheets. Scripts run on the document's first
/// `poll`, or call [`execute_scripts`](ScriptDocument::execute_scripts): `rho`,
/// Preact, its hooks and [`PRELUDE`], then the mock, whose `<body>` is empty
/// for it.
pub fn island_document(
    block: &MockBlock,
    look: &IslandLook,
    images: Images,
    loaded: impl Fn() + Send + Sync + 'static,
    config: DocumentConfig,
) -> Result<ScriptDocument, jsx::JsxError> {
    let script = jsx::compile(&block.source)?;
    let config = DocumentConfig {
        base_url: Some(ISLAND_BASE_URL.to_owned()),
        net_provider: Some(Arc::new(IslandNet {
            images,
            shows: block.images.clone(),
            loaded: Arc::new(loaded),
        })),
        navigation_provider: None,
        shell_provider: None,
        font_ctx: Some(look.fonts.clone()),
        ua_stylesheets: vec![UserAgentStylesheet::default_sheet(), look.sheet.clone()],
        ..config
    };
    let html = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><script>{TALK}</script>\
         <script src=\"/preact.js\"></script><script src=\"/preact-hooks.js\"></script>\
         <script>{PRELUDE}</script><script src=\"/mock.js\"></script></head><body></body></html>"
    );
    let mut document =
        ScriptDocument::from_html(&html, config).with_fetcher(IslandFetcher { mock: script });
    let limits = document.runtime_limits_mut();
    limits.set_heap_size_limit(HEAP_LIMIT);
    Ok(document)
}

/// What a key in `NOR` does to the island the reader last pressed in,
/// by what holds its focus. Every other key is the thread's: an island
/// takes no letter, motion or command in `NOR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandKey {
    /// `enter` on a focused control presses it, as a click would.
    Press,
    /// `enter` on a focused field: the keys go to it, in `MOCK`. Never `i`,
    /// which writes in the draft.
    Type,
    /// `escape`: nothing in the island keeps the focus.
    Leave,
}

/// What `key` does to an island whose focus is on `focused`; `None` when
/// it is the thread's.
pub fn island_key(
    focused: Option<TargetAction>,
    key: &Key,
    modifiers: Modifiers,
) -> Option<IslandKey> {
    let focused = focused?;
    if !modifiers.is_empty() {
        return None;
    }
    match (key, focused) {
        (Key::Named(NamedKey::Enter), TargetAction::Click) => Some(IslandKey::Press),
        (Key::Named(NamedKey::Enter), TargetAction::Focus) => Some(IslandKey::Type),
        (Key::Named(NamedKey::Escape), _) => Some(IslandKey::Leave),
        _ => None,
    }
}

/// What activating a target does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetAction {
    /// Focus a field so the next keys type into it.
    Focus,
    /// Focus the element if it can take focus, then click it.
    Click,
}

/// Where a target is, relative to the island's viewport, in CSS px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Something in an island a reader can act on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IslandTarget {
    pub node: NodeId,
    pub action: TargetAction,
    pub rect: TargetRect,
}

const TARGETS: &str = "a[href], area[href], button, input, select, textarea, summary, \
    [tabindex], [role=button], [role=link], [role=checkbox], [role=tab], \
    [role=menuitem], [role=option], [role=switch], [role=radio]";

/// The events whose listener makes an element a target.
const POINTER_EVENTS: &[&str] = &[
    "click",
    "mousedown",
    "mouseup",
    "pointerdown",
    "pointerup",
    "dblclick",
];

/// The island's targets in document order. Reads layout, so resolve the
/// document first; a target with no box (hidden, `display: none`) is left
/// out.
pub fn island_targets(document: &mut ScriptDocument) -> Vec<IslandTarget> {
    let listening = document.nodes_listening_for(POINTER_EVENTS);
    let doc = document.inner();
    // A listener on the whole page is not something to pick.
    let page = [Some(doc.root_element().id), body(&doc)];
    let listening: HashSet<NodeId> = listening
        .into_iter()
        .filter(|id| !page.contains(&Some(*id)))
        .collect();
    let selected: HashSet<NodeId> = doc
        .query_selector_all(TARGETS)
        .expect("the target selector parses")
        .into_iter()
        .collect();
    let mut targets = Vec::new();
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        stack.extend(node.children.iter().rev().copied());
        let listened = listening.contains(&id);
        if (listened || selected.contains(&id))
            && let Some(target) = target(&doc, id, listened)
        {
            targets.push(target);
        }
    }
    targets
}

/// The control that holds the island's focus, as a target; `None` when
/// nothing does, the page itself does, or it has no box.
pub fn focused_target(document: &mut ScriptDocument) -> Option<IslandTarget> {
    let doc = document.inner();
    let id = doc.get_focussed_node_id()?;
    if id == doc.root_element().id || body(&doc) == Some(id) {
        return None;
    }
    let element = doc.get_node(id)?.element_data()?;
    let action = if is_text_entry(element) {
        TargetAction::Focus
    } else {
        TargetAction::Click
    };
    let bounds = doc.get_client_bounding_rect(id)?;
    Some(IslandTarget {
        node: id,
        action,
        rect: TargetRect {
            x: bounds.x as f32,
            y: bounds.y as f32,
            width: bounds.width as f32,
            height: bounds.height as f32,
        },
    })
}

fn body(doc: &BaseDocument) -> Option<NodeId> {
    doc.query_selector("body").ok().flatten()
}

/// `listened`: a script listens on it for a pointer event.
fn target(doc: &BaseDocument, id: NodeId, listened: bool) -> Option<IslandTarget> {
    let node = doc.get_node(id)?;
    let element = node.element_data()?;
    // Inline elements such as links have no box of their own; this unions
    // their line fragments.
    let bounds = doc.get_client_bounding_rect(id)?;
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
        return None;
    }
    let explicit_target = listened || element.attr(blitz_dom::local_name!("role")).is_some();
    // A disabled control takes no click, even one a script listens for
    // (Blitz's pointer handling reads the attribute the same way).
    if element.attr(blitz_dom::local_name!("disabled")).is_some() {
        return None;
    }
    // `tabindex="-1"` takes no keys unless a script made it clickable.
    if !node.is_focussable() && !explicit_target {
        return None;
    }
    let action = if is_text_entry(element) {
        TargetAction::Focus
    } else {
        TargetAction::Click
    };
    let rect = TargetRect {
        x: bounds.x as f32,
        y: bounds.y as f32,
        width: bounds.width as f32,
        height: bounds.height as f32,
    };
    Some(IslandTarget {
        node: id,
        action,
        rect,
    })
}

fn is_text_entry(element: &blitz_dom::node::ElementData) -> bool {
    use blitz_dom::local_name;
    match &element.name.local {
        name if *name == local_name!("textarea") || *name == local_name!("select") => true,
        name if *name == local_name!("input") => {
            let kind = element
                .attr(local_name!("type"))
                .unwrap_or("text")
                .to_ascii_lowercase();
            !matches!(
                kind.as_str(),
                "button"
                    | "submit"
                    | "reset"
                    | "checkbox"
                    | "radio"
                    | "image"
                    | "file"
                    | "color"
                    | "range"
            )
        }
        _ => element
            .attr(local_name!("contenteditable"))
            .is_some_and(|value| value != "false"),
    }
}

/// Does what picking `target` means: focus it, with the caret after what
/// a field holds, and click it unless it takes typing.
pub fn activate_target(document: &mut ScriptDocument, target: &IslandTarget) {
    let focusable = document
        .inner()
        .get_node(target.node)
        .is_some_and(|node| node.is_focussable());
    if focusable {
        let mut doc = document.inner_mut();
        doc.set_focus_to(target.node);
        // Picked, a field is typed into after what it holds, as the
        // reader means to add to it or take from its end.
        if target.action == TargetAction::Focus {
            doc.with_text_input(target.node, |mut driver| driver.move_to_text_end());
        }
    }
    if target.action == TargetAction::Click {
        let event = {
            let doc = document.inner();
            let Some(node) = doc.get_node(target.node) else {
                return;
            };
            DomEvent::new(
                target.node,
                node.synthetic_click_event(Modifiers::empty()),
                EventDispatchSource::UserAgent,
            )
        };
        document.dispatch_dom_event(event);
    }
    // Run the focus and input events queued above now, not on the next frame.
    document.poll(None);
}
