//! `html` blocks as islands: each runs in a Blitz document of its own, so
//! its scripts reach only its own DOM, never the thread's. That document
//! lives on a worker thread ([`spawn_island`]); the window draws the last
//! frame the worker sent and never waits on it. The [`Island`] component
//! puts it in the page.
//!
//! # Sandbox
//!
//! - **No network, no files.** The document's base URL is `rho-island:///`, it
//!   has no net or navigation provider (images, stylesheets and link clicks
//!   load nothing), and its [`IslandFetcher`] refuses every URL except the
//!   Preact files this crate ships: `<script src="preact.js">` and `<script
//!   src="preact-hooks.js">` (Preact 10.29.4 and its hooks, UMD builds defining
//!   the globals `preact` and `preactHooks`). Inline scripts need no fetch and
//!   run. `fetch()` and `import` of anything else reject with a `TypeError`.
//! - **CPU.** Boa bounds loops per function call ([`LOOP_ITERATION_LIMIT`]) and
//!   keeps its default recursion depth (512) and VM stack limits. A script past
//!   a limit stops with an uncatchable `RuntimeLimitError`, reported through
//!   [`ScriptDocument::take_js_errors`]. Boa has no wall-clock budget: a
//!   function that loops calling another that loops can still run for (limit
//!   squared) iterations. What bounds the window is the worker: when one job
//!   (running scripts, an event, a timer) takes longer than
//!   [`ISLAND_TIME_LIMIT`], the island is dropped. Its thread cannot be killed
//!   and runs on until the script ends.
//! - **No shell.** The document gets no shell provider, so file dialogs,
//!   clipboard reads and writes, cursor and window calls do nothing.
//!
//! # Look
//!
//! An island reads as part of the thread: it starts from rho's background
//! and text colours, the user's font at the editor text size, one reading
//! rhythm row per line, and no body margin ([`IslandLook`]). These are
//! user-agent rules, so any rule of the island's own wins.
//!
//! # Keys
//!
//! An island is used without a mouse through hint labels, as in
//! rho-browser. [`island_targets`] finds every target a reader can act on;
//! the thread labels them together with its own targets
//! ([`hint_labels`](crate::hints::hint_labels)), draws the labels and,
//! when the reader types one, activates it ([`IslandHandle::activate`]).
//! Targets are, in document order:
//!
//! - focusable elements: links with `href`, buttons, form controls, `summary`,
//!   and anything with `tabindex` of 0 or more;
//! - elements with a `click`, `mousedown`, `mouseup`, `pointerdown`,
//!   `pointerup` or `dblclick` listener (a script this crate runs first marks
//!   them with `data-rho-clickable`, since Preact attaches a listener to each
//!   element) or an `onclick` attribute;
//! - elements with an ARIA widget `role` (`button`, `link`, `checkbox`, `tab`,
//!   `menuitem`, `option`, `switch`, `radio`).
//!
//! A text field, text area or `select` takes focus, so the reader's next
//! keys type into it; every other target is focused if it can be and
//! clicked. Once something in the island has focus, Tab and Shift-Tab move
//! through its focusable elements in document order (Blitz's own key
//! handling). Leaving the island (Escape) is the app's key.

mod component;
mod worker;

use blitz_dom::{
    BaseDocument, Document as _, DocumentConfig, FontContext, NodeId, UserAgentStylesheet,
};
use blitz_traits::events::{DomEvent, EventDispatchSource};
use blitz_vibey_script::{FetchError, ScriptDocument, ScriptFetcher};
pub use component::{Island, IslandHandle, IslandProps, use_island};
use keyboard_types::Modifiers;
use url::Url;
pub use worker::{ISLAND_TIME_LIMIT, IslandControl, IslandFrame, IslandUpdate, spawn_island};

/// One `html` block from a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlBlock {
    /// The block's text as the agent wrote it: an HTML document or fragment.
    pub source: String,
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
             body {{ margin: 0; }}\n"
        );
        Self {
            fonts,
            sheet: UserAgentStylesheet::parse(&css),
        }
    }
}

/// The URL every island document lives at.
pub const ISLAND_BASE_URL: &str = "rho-island:///";

/// Boa's loop limit for island scripts: iterations per function call.
/// Generous for real rendering (Preact's loops run over children and
/// props), small enough that a runaway loop stops within a second in a debug
/// build.
pub const LOOP_ITERATION_LIMIT: u64 = 1_000_000;

const PREACT: &str = include_str!("../../assets/preact/preact.min.js");
const PREACT_HOOKS: &str = include_str!("../../assets/preact/hooks.umd.js");

/// Marks elements that get a pointer listener, before any island script
/// runs, so [`island_hints`] can find them.
const MARK_CLICKABLE: &str = r#"(() => {
  const types = new Set(["click", "mousedown", "mouseup", "pointerdown", "pointerup", "dblclick"]);
  let proto = Object.getPrototypeOf(document.documentElement);
  while (proto && !Object.prototype.hasOwnProperty.call(proto, "addEventListener")) {
    proto = Object.getPrototypeOf(proto);
  }
  const add = proto.addEventListener;
  proto.addEventListener = function (type, listener, options) {
    if (this.nodeType === 1 && types.has(String(type)) && this !== document.documentElement && this !== document.body) {
      this.setAttribute("data-rho-clickable", "");
    }
    return add.call(this, type, listener, options);
  };
})();"#;

/// Serves the files islands may load and refuses everything else.
pub struct IslandFetcher;

impl ScriptFetcher for IslandFetcher {
    fn fetch(&self, url: &Url) -> Result<String, FetchError> {
        if url.scheme() != "rho-island" {
            return Err(FetchError::Forbidden(url.clone()));
        }
        match url.path() {
            "/preact.js" => Ok(PREACT.to_owned()),
            "/preact-hooks.js" => Ok(PREACT_HOOKS.to_owned()),
            _ => Err(FetchError::Forbidden(url.clone())),
        }
    }
}

/// Builds the sandboxed document an island runs in, in `look`. `config`
/// carries what the app decides (the viewport); the sandbox replaces its
/// base URL and its net, navigation and shell providers, and `look` its
/// fonts and user-agent sheets. Scripts run on the document's first
/// `poll`, or call [`execute_scripts`](ScriptDocument::execute_scripts).
pub fn island_document(
    block: &HtmlBlock,
    look: &IslandLook,
    config: DocumentConfig,
) -> ScriptDocument {
    let config = DocumentConfig {
        base_url: Some(ISLAND_BASE_URL.to_owned()),
        net_provider: None,
        navigation_provider: None,
        shell_provider: None,
        font_ctx: Some(look.fonts.clone()),
        ua_stylesheets: vec![UserAgentStylesheet::default_sheet(), look.sheet.clone()],
        ..config
    };
    let html = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><script>{MARK_CLICKABLE}</script></head><body>{}</body></html>",
        block.source
    );
    let mut document = ScriptDocument::from_html(&html, config).with_fetcher(IslandFetcher);
    document
        .runtime_limits_mut()
        .set_loop_iteration_limit(LOOP_ITERATION_LIMIT);
    document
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
    [tabindex], [onclick], [data-rho-clickable], [role=button], [role=link], \
    [role=checkbox], [role=tab], [role=menuitem], [role=option], [role=switch], [role=radio]";

/// The island's targets in document order. Reads layout, so resolve the
/// document first; a target with no box (hidden, `display: none`) is left
/// out.
pub fn island_targets(document: &ScriptDocument) -> Vec<IslandTarget> {
    let doc = document.inner();
    doc.query_selector_all(TARGETS)
        .expect("the target selector parses")
        .into_iter()
        .filter_map(|id| target(&doc, id))
        .collect()
}

fn target(doc: &BaseDocument, id: NodeId) -> Option<IslandTarget> {
    let node = doc.get_node(id)?;
    let element = node.element_data()?;
    // Inline elements such as links have no box of their own; this unions
    // their line fragments.
    let bounds = doc.get_client_bounding_rect(id)?;
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
        return None;
    }
    let explicit_target = element.attr(blitz_dom::local_name!("onclick")).is_some()
        || element.attr(blitz_dom::local_name!("role")).is_some()
        || element
            .attrs()
            .iter()
            .any(|attr| &*attr.name.local == "data-rho-clickable");
    // Blitz still counts a `disabled` control as focusable when the
    // attribute has no value, so check the attribute here.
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

/// Does what picking `target` means: focus it, and click it unless it
/// takes typing.
pub fn activate_target(document: &mut ScriptDocument, target: &IslandTarget) {
    let focusable = document
        .inner()
        .get_node(target.node)
        .is_some_and(|node| node.is_focussable());
    if focusable {
        document.inner_mut().set_focus_to(target.node);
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
        // Blitz's click on an element with no default action (a plain
        // button) clears focus; a browser keeps it there, and Tab should
        // go on from the element the reader picked.
        // (Blitz reports no focus as the root element.)
        let focus_cleared = {
            let doc = document.inner();
            doc.get_focussed_node_id() == Some(doc.root_element().id)
        };
        if focusable && focus_cleared {
            document.inner_mut().set_focus_to(target.node);
        }
    }
    // Run the focus and input events queued above now, not on the next frame.
    document.poll(None);
}
