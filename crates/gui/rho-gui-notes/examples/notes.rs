//! The notes system in a window of its own, on a ledger in a fresh
//! directory (or `--state <dir>` to keep one): `Notes` first.
//!
//! `cargo run -p rho-gui-notes --example notes`
//! `:new note`, `:list notes`, `space f` to find a note, `space s` on a
//! note for a reminder.

use std::path::PathBuf;

use dioxus_native::prelude::*;
use dioxus_native::{Config, LogicalSize, WindowAttributes};
use rho_gui_frame::{Font, FrameView, Start, use_frame_root};

thread_local! {
    static START: std::cell::RefCell<Option<Start>> = const { std::cell::RefCell::new(None) };
}

fn app() -> Element {
    use_frame_root(rho_gui_editor::use_prompt_line(), || {
        START
            .with(|start| start.borrow_mut().take())
            .expect("main sets it")
    });
    rsx! { FrameView {} }
}

fn main() -> anyhow::Result<()> {
    let state = match std::env::args().skip_while(|arg| arg != "--state").nth(1) {
        Some(state) => PathBuf::from(state),
        None => std::env::temp_dir().join(format!("rho-gui-notes-{}", std::process::id())),
    };
    std::fs::create_dir_all(&state)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    // Not entered, as rho-gui does not: the window's thread has no reactor.
    let db = rho_db::client::open_shared(&state)?;
    START.with(|start| {
        *start.borrow_mut() = Some(Start {
            attention: rho_ledger::attention::Attention::open(db.clone()),
            db,
            runtime: runtime.handle().clone(),
            systems: vec![rho_gui_notes::make],
            hosts: Vec::new(),
            first: rho_notes::note::notes_address(),
            font: Font {
                family: std::env::var("RHO_GUI_FONT_FAMILY")
                    .unwrap_or_else(|_| "DejaVu Sans".to_owned()),
                weight: 400,
            },
            theme: rho_gui_frame::Theme::OkSolarP3,
        })
    });
    let window = WindowAttributes::default()
        .with_title("rho notes")
        .with_surface_size(LogicalSize::new(1280.0, 832.0));
    dioxus_native::launch_cfg(
        app,
        Vec::new(),
        vec![Box::new(Config::new().with_window_attributes(window))],
    );
    drop(runtime);
    Ok(())
}
