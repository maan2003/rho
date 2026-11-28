//! The agents' screens in a window of their own, over real hosts.
//!
//! `cargo run -p rho-gui2-agents --example preview -- --attach
//! lab=local:/run/user/1000/rho` opens the list of worksets on a fresh
//! database, with the chat system beside it for the threads (where pushes
//! and fetches wait). `--open workset:<id>` opens a place first.

use std::cell::RefCell;

use clap::Parser;
use dioxus_native::prelude::*;
use dioxus_native::{Config, LogicalSize, WindowAttributes};
use rho_agent_hosts::HostSpec;
use rho_gui2_frame::{Address, Font, FrameView, Start, use_frame_root};

#[derive(Parser)]
struct Args {
    /// A host as `<name>=local[:<runtime-dir>]` or `<name>=iroh:…`.
    #[arg(long, value_name = "NAME=TARGET")]
    attach: Vec<String>,
    /// The place in view at first, such as `workset:<id>`.
    #[arg(long, value_name = "ADDRESS")]
    open: Option<String>,
}

thread_local! {
    static START: RefCell<Option<Start>> = const { RefCell::new(None) };
}

fn app() -> Element {
    use_frame_root(|| {
        START
            .with(|start| start.borrow_mut().take())
            .expect("main sets it")
    });
    rsx! { FrameView {} }
}

fn main() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .try_init();
    let args = Args::parse();
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let _entered = runtime.enter();
    // A database of its own: the preview's state is not the user's.
    let state = std::env::temp_dir().join(format!("rho-gui2-agents-preview-{}", std::process::id()));
    std::fs::create_dir_all(&state)?;
    let db = rho_db::client::open_shared(&state)?;
    rho_agent_hosts::fido::init(db.clone());
    let hosts = args
        .attach
        .iter()
        .map(|host| {
            HostSpec::parse(host, "rho").map_err(|error| anyhow::anyhow!("--attach {host}: {error}"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let first = match &args.open {
        Some(address) => {
            Address::parse(address).ok_or_else(|| anyhow::anyhow!("--open {address}: no address"))?
        }
        None => rho_gui2_agents::worksets(),
    };
    let font = Font {
        family: std::env::var("RHO_GUI_FONT_FAMILY").unwrap_or_else(|_| "Rho Font".into()),
        weight: std::env::var("RHO_GUI_FONT_WEIGHT")
            .ok()
            .and_then(|weight| weight.parse().ok())
            .unwrap_or(400),
    };
    START.with(|start| {
        *start.borrow_mut() = Some(Start {
            db,
            runtime: runtime.handle().clone(),
            systems: vec![rho_gui2_chat::make, rho_gui2_agents::make],
            hosts,
            first,
            font,
        })
    });
    let window = WindowAttributes::default()
        .with_title("rho agents")
        .with_surface_size(LogicalSize::new(1280.0, 832.0));
    dioxus_native::launch_cfg(
        app,
        Vec::new(),
        vec![Box::new(Config::new().with_window_attributes(window))],
    );
    rho_agent_hosts::connection::close();
    drop(runtime);
    Ok(())
}
