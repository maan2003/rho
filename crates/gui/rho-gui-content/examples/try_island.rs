//! A window showing one message as the thread will: its HTML parts, and
//! each island live on its worker. `f` labels every island target in the
//! window; typing a label picks it; `escape` gives the keys back to the
//! page.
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
use rho_gui_content::{
    Fences, Island, IslandLook, PagePick, Part, render_message, use_island, use_picker,
};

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
    use_context_provider(rho_gui_content::Images::default);
    let family =
        use_hook(|| std::env::var("RHO_GUI_FONT_FAMILY").unwrap_or_else(|_| "Rho Font".to_owned()));
    let parts = use_hook(|| render_message(&message(), &Default::default(), Fences::Islands).parts);
    let picker = use_picker();
    let root: Signal<Option<Rc<MountedData>>> = use_signal(|| None);

    let keys = move |event: KeyboardEvent| {
        if picker.key(&event.data()) {
            event.prevent_default();
            return;
        }
        match event.key() {
            Key::Named(NamedKey::Escape) => {
                if let Some(root) = root.peek().clone() {
                    spawn(async move {
                        let _ = root.set_focus(true).await;
                    });
                }
            }
            Key::Character(text) if text == "f" => {
                if let Some(root) = root.peek().clone() {
                    event.prevent_default();
                    // The page's own links open nothing here.
                    picker.start(root, Callback::new(|_: PagePick| {}));
                }
            }
            _ => {}
        }
    };

    rsx! {
        style { {TOKENS} }
        style { {rho_gui_content::CSS} }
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
            for part in parts.iter() {
                match part {
                    Part::Html(html) => rsx! { div { class: "rho-message", dangerous_inner_html: "{html}" } },
                    Part::Island(block) => {
                        let block = block.clone();
                        rsx! { Mock { block } }
                    }
                }
            }
            div { class: "mode", if picker.picking() { "picking" } else { "NOR · f picks" } }
        }
    }
}

#[component]
fn Mock(block: rho_gui_content::MockBlock) -> Element {
    // What the island sends its agent goes to the terminal here.
    let island = use_island(
        move || block.clone(),
        || {
            Some(Box::new(
                |payload: rho_gui_content::MockPayload, cause: rho_gui_content::MockCause| {
                    println!("said {} ({cause:?})", payload.as_str())
                },
            ))
        },
    );
    rsx! { Island { island } }
}

const CSS: &str = r#"
.root { margin: 0; padding: 24px 32px; min-height: 100vh; background: var(--reading-surface);
        color: var(--reading-text); font-size: var(--editor-text); line-height: var(--row);
        outline: none; }
.root > * { max-width: 80ch; }
.mode { position: fixed; bottom: 8px; right: 16px; color: var(--quiet); }
"#;
