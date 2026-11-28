//! A window showing one message as the thread will: its HTML parts, and
//! each island live on its worker. Keys as the frame routes them: `f`
//! shows hint labels over every island's targets; typing a label picks
//! it; `escape` gives the keys back to the page.
//!
//! The page and its islands are set in rho's tokens and in Rho Font, or in
//! the family `RHO_GUI_FONT_FAMILY` names.
//!
//! `cargo run -p rho-gui-content --example try_island -- [message.md]`

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use blitz_dom::FontContext;
use dioxus_native::prelude::*;
use parley::fontique::Blob;
use rho_gui_content::hints::hint_labels;
use rho_gui_content::{Island, IslandHandle, IslandLook, Part, render_message, use_island};

/// rho-gui-frame's design tokens, read from their one home.
const TOKENS: &str = concat!(
    include_str!("../../rho-gui-frame/src/tokens.css"),
    include_str!("../../rho-gui-frame/src/themes/rho-oksolar-p3.css")
);

thread_local! {
    static LOOK: RefCell<Option<IslandLook>> = const { RefCell::new(None) };
}

fn main() {
    let mut fonts = FontContext::default();
    fonts.collection.register_fonts(
        Blob::new(Arc::new(
            include_bytes!("../../rho-gui/assets/fonts/rho-font/RhoFont-Regular.ttf").to_vec(),
        ) as _),
        None,
    );
    let family = std::env::var("RHO_GUI_FONT_FAMILY").unwrap_or_else(|_| "Rho Font".to_owned());
    LOOK.with(|look| {
        *look.borrow_mut() = Some(IslandLook::new(fonts.clone(), &family, 400, TOKENS));
    });
    let window = dioxus_native::WindowAttributes::default()
        .with_title("rho island")
        .with_surface_size(dioxus_native::LogicalSize::new(1280.0, 832.0));
    dioxus_native::launch_cfg(
        app,
        Vec::new(),
        vec![Box::new(
            dioxus_native::Config::new()
                .with_window_attributes(window)
                .with_font_ctx(fonts),
        )],
    );
}

fn message() -> String {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/examples/sample.md").to_owned());
    std::fs::read_to_string(path).expect("a readable message")
}

fn app() -> Element {
    use_context_provider(|| LOOK.with(|look| look.borrow_mut().take()).unwrap());
    let family =
        use_hook(|| std::env::var("RHO_GUI_FONT_FAMILY").unwrap_or_else(|_| "Rho Font".to_owned()));
    let parts = use_hook(|| render_message(&message()).parts);
    let mut islands: Signal<Vec<IslandHandle>> = use_signal(Vec::new);
    let mut hinting = use_signal(|| false);
    let mut typed = use_signal(String::new);
    let root: Signal<Option<Rc<MountedData>>> = use_signal(|| None);

    // Every island's targets, labelled together, as (island, target, label).
    let labelled = move || {
        let mut entries = Vec::new();
        let mut weights = Vec::new();
        for (at, island) in islands.read().iter().enumerate() {
            for (index, target) in island.targets().iter().enumerate() {
                entries.push((at, index, target.rect));
                weights.push(f64::from(target.rect.width * target.rect.height));
            }
        }
        entries
            .into_iter()
            .zip(hint_labels(&weights))
            .map(|((at, index, rect), label)| (at, index, rect, label))
            .collect::<Vec<_>>()
    };

    let keys = move |event: KeyboardEvent| {
        let key = event.key();
        if key == Key::Named(NamedKey::Escape) {
            hinting.set(false);
            typed.set(String::new());
            if let Some(root) = root.peek().clone() {
                spawn(async move {
                    let _ = root.set_focus(true).await;
                });
            }
            return;
        }
        let Key::Character(text) = key else {
            return;
        };
        if !hinting() {
            if text == "f" {
                event.prevent_default();
                hinting.set(true);
            }
            return;
        }
        event.prevent_default();
        let typed_now = format!("{}{text}", typed());
        let entries = labelled();
        if let Some((at, index, _, _)) = entries.iter().find(|entry| entry.3 == typed_now) {
            islands.read()[*at].activate(*index);
            hinting.set(false);
            typed.set(String::new());
        } else if entries.iter().any(|entry| entry.3.starts_with(&typed_now)) {
            typed.set(typed_now);
        } else {
            hinting.set(false);
            typed.set(String::new());
        }
    };

    let labels = if hinting() { labelled() } else { Vec::new() };
    let mut island_at = 0;
    rsx! {
        style { {TOKENS} }
        style { {CSS} }
        div {
            class: "root",
            style: "font-family: \"{family}\", \"Rho Font\", sans-serif;",
            tabindex: "0",
            onmounted: move |event: MountedEvent| {
                let element = event.data();
                let mut root = root;
                root.set(Some(element.clone()));
                spawn(async move {
                    let _ = element.set_focus(true).await;
                });
            },
            onkeydown: keys,
            article { class: "rho-message",
                for part in parts.iter() {
                    match part {
                        Part::Html(html) => rsx! { div { dangerous_inner_html: "{html}" } },
                        Part::Island(block) => {
                            let at = island_at;
                            island_at += 1;
                            let block = block.clone();
                            let these: Vec<_> = labels.iter().filter(|l| l.0 == at).cloned().collect();
                            rsx! {
                                IslandSlot { block, on_handle: move |handle| islands.write().push(handle), labels: these }
                            }
                        }
                    }
                }
            }
            div { class: "mode", if hinting() { "hints {typed}" } else { "NOR · f for hints" } }
        }
    }
}

#[derive(Props, Clone, PartialEq)]
struct IslandSlotProps {
    block: rho_gui_content::HtmlBlock,
    on_handle: EventHandler<IslandHandle>,
    labels: Vec<(usize, usize, rho_gui_content::island::TargetRect, String)>,
}

#[component]
fn IslandSlot(props: IslandSlotProps) -> Element {
    let block = props.block.clone();
    let island = use_island(move || block);
    use_hook(|| props.on_handle.call(island));
    rsx! {
        div { class: "slot",
            Island { island }
            for (_, _, rect, label) in props.labels.iter() {
                span { class: "hint", style: "left: {rect.x}px; top: {rect.y}px;", "{label}" }
            }
        }
    }
}

const CSS: &str = r#"
.root { margin: 0; padding: 24px 32px; min-height: 100vh; background: var(--reading-surface);
        color: var(--reading-text); font-size: var(--editor-text); line-height: var(--row);
        outline: none; }
.rho-message { max-width: 760px; }
a { color: var(--answer); }
pre { background: var(--command-strip); padding: 8px 10px; }
table { border-collapse: collapse; }
td, th { border: 1px solid var(--seam); padding: 2px 8px; }
.slot { position: relative; margin: 12px 0; outline: 1px dashed var(--seam); }
.rho-island-stopped { color: var(--quiet); }
.hint { position: absolute; background: #e3b341; color: #1f241e; font-size: 12px;
        line-height: 14px; padding: 0 3px; }
.mode { position: fixed; bottom: 8px; right: 16px; color: var(--quiet); }
"#;
