//! rho-gui: the rho window drawn by Blitz. The binary only composes:
//! it opens the database, loads the fonts, lists the systems, and hands
//! them to the frame (`rho-gui-frame`), which attaches the hosts.

mod fonts;
mod renderer;

use std::cell::RefCell;
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::Parser;
use dioxus_native::prelude::*;
use dioxus_native::winit::platform::wayland::WindowAttributesWayland;
use dioxus_native::{Config, LogicalSize, WindowAttributes};
use rho_agent_hosts::HostSpec;
use rho_gui_content::IslandLook;
use rho_gui_frame::{Address, DESK, FrameView, Start, TOKENS, use_frame_root};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "rho-gui", about = "The rho window, drawn by Blitz")]
struct Args {
    /// Attach an agent host as `<name>=local[:<runtime-dir>]`,
    /// `<name>=iroh:<endpoint-id>@<ssh-dest>`, `<name>=iroh:<endpoint-id>`
    /// or `<name>=rho://…`. Repeatable. Without it, the hosts attached when
    /// rho-gui last ran are attached again; with it, these replace them.
    #[arg(long, value_name = "NAME=TARGET")]
    attach: Vec<String>,

    /// Rho executable on SSH hosts.
    #[arg(long, value_name = "PATH", default_value = "rho")]
    remote_rho: String,
}

/// The window's Wayland app_id, which names its desktop entry.
const APP_ID: &str = "rho-gui";

thread_local! {
    /// Set by `main` before the window opens, taken once by [`app`]: the
    /// window runs on the thread that launched it.
    static START: RefCell<Option<Start>> = const { RefCell::new(None) };
    /// The window's fonts and tokens, for the islands in messages; set and
    /// taken as [`START`] is.
    static LOOK: RefCell<Option<IslandLook>> = const { RefCell::new(None) };
    /// The window's fonts, for the text editors; set and taken as
    /// [`START`] is.
    static FONTS: RefCell<Option<rho_gui_editor::Fonts>> = const { RefCell::new(None) };
}

fn main() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
    if let Err(error) = run() {
        eprintln!("rho-gui: {error:#}");
        std::process::exit(1);
    }
}

/// The window's own database. The one the gpui rho-gui kept, under the
/// state directory's `rho`, stays where it was, untouched.
fn state_dir() -> Result<PathBuf> {
    let base = dirs::state_dir().context("state directory not available")?;
    Ok(base.join("rho-gui"))
}

fn run() -> Result<()> {
    let args = Args::parse();
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .map_err(|_| anyhow::anyhow!("failed to install the AWS-LC rustls crypto provider"))?;
    }
    let db = rho_db::client::open_shared(&state_dir()?).context("open the client database")?;
    rho_agent_hosts::fido::init(db.clone());
    let hosts = host_specs(&args, &db)?;
    rho_agent_hosts::saved::save(&db, &hosts);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start the tokio runtime")?;
    let renderer = renderer::choose()?;
    let (font_ctx, font) = fonts::load()?;
    let look = IslandLook::new(font_ctx.clone(), &font.family, font.weight, TOKENS);
    LOOK.with(|slot| *slot.borrow_mut() = Some(look));
    FONTS.with(|slot| *slot.borrow_mut() = Some(rho_gui_editor::Fonts(font_ctx.clone())));
    START.with(|start| {
        *start.borrow_mut() = Some(Start {
            db,
            runtime: runtime.handle().clone(),
            systems: vec![
                rho_gui_chat::make,
                rho_gui_desk::make,
                rho_gui_raw::make,
                rho_gui_notes::make,
            ],
            hosts,
            first: Address::new(DESK, ""),
            font,
        })
    });
    // Wayland compositors find the launcher icon by matching the app_id
    // against the desktop entry: `rho-gui.desktop`, which installs
    // `assets/icons/rho-gui.svg`.
    let window = WindowAttributes::default()
        .with_title("rho")
        .with_surface_size(LogicalSize::new(1280.0, 832.0))
        .with_platform_attributes(Box::new(
            WindowAttributesWayland::default().with_name(APP_ID, ""),
        ));
    dioxus_native::launch_cfg(
        app,
        Vec::new(),
        vec![Box::new(
            Config::new()
                .with_window_attributes(window)
                .with_font_ctx(font_ctx)
                .with_renderer(renderer),
        )],
    );
    // Before the runtime goes: a host still waiting out a reconnect delay
    // would otherwise be polled into the runtime's shutdown.
    rho_agent_hosts::connection::close();
    drop(runtime);
    Ok(())
}

fn app() -> Element {
    use_context_provider(|| {
        LOOK.with(|look| look.borrow_mut().take())
            .expect("main sets the look before the window opens")
    });
    use_context_provider(|| {
        FONTS
            .with(|fonts| fonts.borrow_mut().take())
            .expect("main sets the fonts before the window opens")
    });
    use_frame_root(|| {
        START
            .with(|start| start.borrow_mut().take())
            .expect("main sets the start before the window opens")
    });
    rsx! { FrameView {} }
}

fn host_specs(args: &Args, db: &rho_db::RhoDb) -> Result<Vec<HostSpec>> {
    if args.attach.is_empty() {
        return Ok(rho_agent_hosts::saved::load(db));
    }
    args.attach
        .iter()
        .map(|host| {
            HostSpec::parse(host, &args.remote_rho)
                .map_err(|error| anyhow::anyhow!("--attach {host}: {error}"))
        })
        .collect()
}
