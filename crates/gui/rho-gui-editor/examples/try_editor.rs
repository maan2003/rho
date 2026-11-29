//! A window with the three editors rho-gui uses: a note that fills the
//! page, a draft as tall as its text, and a prompt line, under a root that
//! routes keys as the frame does (`NOR`/`INS`, escape back to `NOR`).
//!
//! `cargo run -p rho-gui-editor --example try_editor`
//! In `NOR`: `tab` moves between the editors, `i a I A o O` write, the
//! editor's own keys move. In `INS`: `escape` goes back to `NOR`.

use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_gui_editor::{Editor, Height, NormalKey, Options, TextEditor, use_editor};

fn main() {
    let window = dioxus_native::WindowAttributes::default()
        .with_title("rho editor")
        .with_surface_size(dioxus_native::LogicalSize::new(1280.0, 832.0));
    dioxus_native::launch_cfg(
        app,
        Vec::new(),
        vec![Box::new(
            dioxus_native::Config::new().with_window_attributes(window),
        )],
    );
}

const NOTE: &str = "Bring the signed copy on Monday\n\nThe lease office wants the original, not a scan. Ask about the parking spot too, since the old one was given to the new tenant on the second floor without anyone asking us first.\n- a list item that is long enough to wrap onto a second row so the hanging indent shows under its words\n- short item\n> a quoted line that also runs long enough to wrap and hang under the words after its marker\n1. first numbered thing to do, again long enough to wrap around the measure of eighty letters\n";

fn app() -> Element {
    let note = use_editor(|| Options::new(NOTE, Height::Fill));
    let draft = use_editor(|| Options::new("", Height::Content));
    let line = use_editor(|| Options::new("snooze note ", Height::Line));
    let editors = [note, draft, line];
    let mut at = use_signal(|| 0usize);
    let mut insert = use_signal(|| false);
    let root: Signal<Option<Rc<MountedData>>> = use_signal(|| None);

    let keys = move |event: KeyboardEvent| {
        let mut editor: TextEditor = editors[at()];
        let key = event.key();
        if insert() {
            if key == Key::Named(NamedKey::Escape) {
                event.prevent_default();
                insert.set(false);
                if let Some(root) = root.peek().clone() {
                    spawn(async move {
                        let _ = root.set_focus(true).await;
                    });
                }
            }
            return;
        }
        if key == Key::Named(NamedKey::Tab) {
            event.prevent_default();
            at.set((at() + 1) % editors.len());
            return;
        }
        match editor.normal_key(&event.data()) {
            NormalKey::Handled => event.prevent_default(),
            NormalKey::Insert => {
                event.prevent_default();
                insert.set(true);
                editor.focus();
            }
            // No minibuffer here to ask what to select.
            NormalKey::Passed | NormalKey::Select => {}
        }
    };

    let mode = if insert() { "INS" } else { "NOR" };
    let names = ["note", "draft", "line"];
    rsx! {
        style { {CSS} }
        div {
            class: "root",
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
            div { class: "status",
                span { class: if insert() { "mode ins" } else { "mode" }, "{mode}" }
                span { " · {names[at()]} · note v{note.version()} · draft v{draft.version()}" }
            }
            div { class: "title", "Bring the signed copy on Monday" }
            div { class: "draft",
                Editor { editor: draft, caret: at() == 1, class: "marked" }
            }
            div { class: "line",
                span { class: "question", ":" }
                Editor { editor: line, caret: at() == 2, class: "prompt" }
            }
            Editor { editor: note, caret: at() == 0, class: "note" }
        }
    }
}

const CSS: &str = r#"
:root {
  --reading-surface: oklch(23.0% 0.018 150);
  --reading-text: oklch(70.9% 0.012 95);
  --title: oklch(78.0% 0.012 95);
  --quiet: oklch(56.0% 0.012 110);
  --marked: oklch(72.0% 0.072 185);
  --marked-bar: oklch(60.0% 0.085 185);
  --keys-in-motion: oklch(82.0% 0.125 185);
  --point: oklch(78.0% 0.012 95);
  --command-strip: oklch(25.4% 0.019 150);
}
html, body { margin: 0; height: 100%; background: var(--reading-surface); }
.root {
  height: 100vh; display: flex; flex-direction: column; outline: none;
  color: var(--reading-text); font-size: 15.5px; line-height: 24px; font-weight: 400;
  font-family: "DejaVu Sans", sans-serif;
  padding: 0 calc(50% - 64ch);
}
.status { height: 32px; line-height: 32px; text-align: right; color: var(--quiet); font-size: 14.5px; }
.mode.ins { color: var(--keys-in-motion); font-weight: 700; }
.title { color: var(--title); margin-top: 14px; }
.draft { margin-top: 24px; border-left: 2px solid var(--marked-bar); padding-left: 10px; max-width: 80ch; }
.marked { color: var(--marked); caret-color: var(--point); }
.line { margin-top: 24px; display: flex; background: var(--command-strip); max-width: 80ch; }
.line .question { color: var(--quiet); padding: 0 8px; }
.prompt { flex: 1; color: var(--title); caret-color: var(--keys-in-motion); }
.note { flex: 1; margin-top: 24px; max-width: 80ch; caret-color: var(--point); }
"#;
