//! rho-gui: the rho window drawn by Blitz. The binary only composes:
//! it opens the database, loads the fonts, lists the systems, and hands
//! them to the frame (`rho-gui-frame`), which attaches the hosts.

mod application;
mod chime;
#[cfg(test)]
mod command_ranking;
mod cores;
mod fonts;
mod idle;
mod links;
mod renderer;
mod settings;
mod telemetry;

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use blitz_traits::shell::ShellProvider;
use clap::Parser;
use dioxus_native::prelude::*;
use dioxus_native::winit::event::WindowEvent;
use dioxus_native::winit::platform::wayland::WindowAttributesWayland;
use dioxus_native::{CompositeAlphaMode, Config, LogicalSize, WindowAttributes};
use futures::StreamExt as _;
use futures::channel::{mpsc, oneshot};
use rho_agent_hosts::HostSpec;
use rho_gui_content::IslandLook;
use rho_gui_frame::{Address, DESK, Frame, FrameView, Start, System, use_frame_root};
use rho_ledger::attention::Attention;
use tracing_subscriber::EnvFilter;

use crate::application::{Claim, Service};

#[global_allocator]
static ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

/// jemalloc gives freed pages back to the system on a thread of its own:
/// purged where they were freed, one free on the window's thread waited
/// tens of milliseconds on `madvise`. Read before `MALLOC_CONF`, which a
/// heap profile still turns on with. Linux only: jemalloc is prefixed on
/// Android and Apple's systems, and has background threads on neither.
#[cfg(target_os = "linux")]
#[unsafe(export_name = "malloc_conf")]
static MALLOC_CONF: &[u8; 23] = b"background_thread:true\0";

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

    /// A pairing link (`rho://…`, which `rho` prints on the host) to name,
    /// attach and pair with. With a rho-gui already running, it goes to that
    /// one.
    #[arg(value_name = "LINK")]
    link: Option<String>,

    /// Write a Dial9 CPU profile of the whole run on exit, with each frame's
    /// resolve and paint and the events and polls between frames on its
    /// timeline, and the frames as JSON beside it.
    #[arg(long, value_name = "FILE")]
    cpu_profile: Option<PathBuf>,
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
    /// What the desktop asks of this rho-gui, with the link it was started
    /// with first; set and taken as [`START`] is. With no session bus there
    /// is none, and the link is [`LINK`].
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
    static LINK: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Says which termination signal came; set and taken as [`START`] is.
    static QUIT: RefCell<Option<oneshot::Receiver<&'static str>>> = const { RefCell::new(None) };
    /// When the user goes idle and comes back to the device
    /// ([`idle::watch`]); set and taken as [`START`] is.
    static IDLE: RefCell<Option<mpsc::UnboundedReceiver<idle::Idle>>> =
        const { RefCell::new(None) };
    /// The window's fonts, for the text editors; set and taken as
    /// [`START`] is.
    static FONTS: RefCell<Option<rho_gui_editor::Fonts>> = const { RefCell::new(None) };
    /// The mail copy, being read since the database opened; set and taken
    /// as [`START`] is, by [`chat`].
    static MAIL: RefCell<Option<rho_gui_chat::Reading>> = const { RefCell::new(None) };
    /// A copy of the ledger's marks as it opened; set and taken as
    /// [`START`] is, by [`desk`].
    static MARKS: RefCell<Option<Arc<rho_dealer::Snapshot>>> = const { RefCell::new(None) };
    /// The links clicked in the window ([`links`]); set and taken as
    /// [`START`] is.
    static CLICKS: RefCell<Option<mpsc::UnboundedReceiver<String>>> = const { RefCell::new(None) };
}

/// Chat, with the mail `main` began reading.
fn chat(frame: Frame) -> std::rc::Rc<dyn System> {
    let reading = MAIL
        .with(|slot| slot.borrow_mut().take())
        .expect("main reads the mail before the window makes its systems, once");
    rho_gui_chat::make(frame, reading)
}

/// The desk, with the chime this device sounds, telling the performance
/// report of each rank, and the ledger's marks as it opened.
fn desk(frame: Frame) -> std::rc::Rc<dyn System> {
    let marks = MARKS
        .with(|slot| slot.borrow_mut().take())
        .expect("main reads the ledger before the window makes its systems, once");
    rho_gui_desk::make(frame, chime::play, telemetry::ranked, marks)
}

fn main() {
    // The browser starts this binary as its extension's native host.
    if rho_browser::native_host::is_invocation(&std::env::args().collect::<Vec<_>>()) {
        if let Err(error) = rho_browser::native_host::run() {
            eprintln!("rho browser native host: {error:#}");
            std::process::exit(1);
        }
        return;
    }
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
    // This thread draws the frames.
    cores::favor_this_thread();
    if let Err(error) = run() {
        eprintln!("rho-gui: {error:#}");
        std::process::exit(1);
    }
}

/// The client's state: one database, the one every rho-gui before this
/// one kept too.
fn state_dir() -> Result<PathBuf> {
    let base = dirs::state_dir().context("state directory not available")?;
    Ok(base.join("rho"))
}

fn run() -> Result<()> {
    let args = Args::parse();
    let state_dir = state_dir()?;
    // The name before the database: a second rho-gui hands its link (or, with
    // none, asks to be brought forward) to the one that runs, and one that is
    // starting already gets what is asked of it meanwhile.
    match application::claim(args.link.clone()) {
        Ok(Claim::Ours(service)) => SERVICE.with(|slot| *slot.borrow_mut() = Some(service)),
        Ok(Claim::HandedOff) => return Ok(()),
        Err(error) => {
            tracing::warn!(%error, "no {} on the session bus; links from elsewhere cannot reach this rho-gui", application::NAME);
            LINK.with(|slot| *slot.borrow_mut() = args.link.clone());
        }
    }
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let mut provider = rustls::crypto::aws_lc_rs::default_provider();
        provider.kx_groups = vec![
            rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768,
            rustls::crypto::aws_lc_rs::kx_group::SECP384R1,
            rustls::crypto::aws_lc_rs::kx_group::X25519,
            rustls::crypto::aws_lc_rs::kx_group::SECP256R1,
        ];
        provider.cipher_suites = vec![
            rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_256_GCM_SHA384,
            rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256,
            rustls::crypto::aws_lc_rs::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
        ];
        provider
            .install_default()
            .map_err(|_| anyhow::anyhow!("failed to install the AWS-LC rustls crypto provider"))?;
    }
    // Opened before anything else: the hosts to attach are in it, and
    // everything that keeps a cache is handed it now. A second rho stops
    // at the door rather than running on with none of its own state.
    let db = rho_db::client::open_shared(&state_dir).context("open the client database")?;
    let hosts = host_specs(&args, &db)?;
    // Temporary client-side migration: map any pre-PQ Ed25519 host id whose
    // cached mail log shares its first message with an attached ML-DSA-65 host,
    // before the ledger and mail cache open so marks, recent places, drafts,
    // and queued outbox messages all follow the new host id.
    rho_gui_chat::migrate_legacy_hosts(&db, &hosts);
    // The ledger is read on a thread of its own while the window is made,
    // and the mail thread claims with a copy of its marks, which the desk's
    // rank reads whole on its own thread.
    let (marks, copied) = std::sync::mpsc::channel();
    let ledger = std::thread::Builder::new()
        .name("rho-gui ledger".into())
        .spawn({
            let db = db.clone();
            move || {
                let opened = Attention::open(db);
                let copy = Arc::new(opened.0.marks.snapshot());
                let _ = marks.send(copy.clone());
                (opened, copy)
            }
        })
        .context("start the thread to read the ledger on")?;
    let mail = rho_gui_chat::read(db.clone(), copied);
    MAIL.with(|slot| *slot.borrow_mut() = Some(mail));
    // Temporary, until it has run once on each device: the action journal
    // is gone, and its table with it.
    if db.read().has_table("gui_action_journal_v3") {
        let db = db.clone();
        futures::executor::block_on(async move {
            let mut write = db.write().await;
            write.delete_table("gui_action_journal_v3");
            write.commit();
        });
    }
    let (told, idle) = mpsc::unbounded();
    idle::watch(told);
    IDLE.with(|slot| *slot.borrow_mut() = Some(idle));
    rho_agent_hosts::fido::init(db.clone());
    if let Err(error) = rho_agents_client::cache::init(db.clone()) {
        tracing::warn!(%error, "the agent mirror is unavailable; this session starts from the agent host");
    }
    rho_agents_client::cache::set_state_dir(state_dir);
    rho_agent_hosts::saved::save(&db, &hosts);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start the tokio runtime")?;
    // SVG text's fonts are loaded once, scanning the system's fonts twice
    // (fontdb's, then fontique's names for the generic families): loaded
    // here, the first SVG laid out does not wait on them.
    runtime.spawn_blocking(blitz_dom::util::load_svg_fonts);
    let (quit, quitting) = oneshot::channel();
    runtime.spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut terminate), Ok(mut interrupt)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) else {
            tracing::error!("failed to register the termination signal handlers");
            return;
        };
        let signal = tokio::select! {
            _ = terminate.recv() => "SIGTERM",
            _ = interrupt.recv() => "SIGINT",
        };
        let _ = quit.send(signal);
    });
    QUIT.with(|slot| *slot.borrow_mut() = Some(quitting));
    let telemetry = telemetry::start(args.cpu_profile.clone())?;
    let renderer = renderer::choose()?;
    telemetry::chose(&renderer);
    let settings = settings::load()?;
    let (font_ctx, font) = fonts::load(&settings)?;
    let look = IslandLook::new(
        font_ctx.clone(),
        &font.family,
        font.weight,
        settings.theme.tokens(),
    );
    LOOK.with(|slot| *slot.borrow_mut() = Some(look));
    FONTS.with(|slot| *slot.borrow_mut() = Some(rho_gui_editor::Fonts(font_ctx.clone())));
    let (attention, copied) = ledger
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    MARKS.with(|slot| *slot.borrow_mut() = Some(copied));
    // What the user said is written down off the window's thread; the
    // window waits for it as it closes.
    let writes = attention.0.writes();
    START.with(|start| {
        *start.borrow_mut() = Some(Start {
            attention,
            db: db.clone(),
            runtime: runtime.handle().clone(),
            systems: vec![
                chat,
                desk,
                rho_gui_raw::make,
                rho_gui_agents::make,
                telemetry::make,
            ],
            hosts,
            first: Address::new(DESK, ""),
            font,
            theme: settings.theme,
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
    let (navigation, clicks) = links::Clicks::new();
    CLICKS.with(|slot| *slot.borrow_mut() = Some(clicks));
    // The window fetches only the images messages show: those attached,
    // and the files agents' messages name, read on their hosts.
    let images = rho_gui_content::Images::default();
    let net = Arc::new(images.clone());
    dioxus_native::launch_cfg(
        app,
        vec![Box::new(move || {
            Box::new(images.clone()) as Box<dyn std::any::Any>
        })],
        vec![Box::new(
            Config::new()
                .with_window_attributes(window)
                .with_font_ctx(font_ctx)
                .with_renderer(renderer.renderer())
                // The window is drawn edge to edge: the compositor need not
                // blend it with what is behind.
                .with_alpha_mode(CompositeAlphaMode::Opaque)
                .with_navigation_provider(navigation)
                .with_net_provider(net),
        )],
    );
    // Before the runtime goes: a host still waiting out a reconnect delay
    // would otherwise be polled into the runtime's shutdown.
    writes.flush();
    rho_agent_hosts::connection::close();
    rho_agents_client::cache::close();
    if let Err(error) = telemetry.finish() {
        eprintln!("rho-gui: {error:#}");
    }
    // The window is gone and everything it ran has written what it keeps.
    // Settled, the file opens at once on the next start instead of being
    // repaired as after a crash. Its write lock is never let go, so
    // nothing still running on another thread commits after it.
    let closed = runtime
        .block_on(db.settle())
        .context("close the client database")?;
    std::mem::forget(closed);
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
    // In the window's fonts, so after them.
    let line = rho_gui_editor::use_prompt_line();
    let frame = use_frame_root(line, || {
        START
            .with(|start| start.borrow_mut().take())
            .expect("main sets the start before the window opens")
    });
    use_effect(move || telemetry::shown(frame.in_view()));
    let window = dioxus_native::use_window();
    // A termination signal closes the window as the user would, so what
    // follows it in `run` settles the database.
    use_hook(|| {
        let quitting = QUIT.with(|slot| slot.borrow_mut().take());
        let shell = try_consume_context::<Arc<dyn ShellProvider>>();
        if let (Some(quitting), Some(shell)) = (quitting, shell) {
            spawn(async move {
                if let Ok(signal) = quitting.await {
                    tracing::info!(signal, "termination signal received; quitting");
                    shell.request_window_close();
                }
            });
        }
    });
    use_hook(move || {
        if let Some(clicks) = CLICKS.with(|slot| slot.borrow_mut().take()) {
            spawn(links::open(frame, clicks));
        }
    });
    // Whether the user is at the window: idle or back to the device, and
    // with the keyboard or without.
    use_hook(move || {
        if let Some(mut told) = IDLE.with(|slot| slot.borrow_mut().take()) {
            spawn(async move {
                while let Some(idle) = told.next().await {
                    match idle {
                        idle::Idle::Idled(since) => frame.idled(since),
                        idle::Idle::Resumed => frame.resumed(),
                    }
                }
            });
        }
    });
    dioxus_native::use_window_event(move |event, _| {
        if let WindowEvent::Focused(focused) = event {
            frame.focused(*focused);
        }
    });
    use_hook(
        move || match SERVICE.with(|slot| slot.borrow_mut().take()) {
            Some(service) => {
                spawn(application::serve(service, frame, window));
            }
            None => {
                if let Some(link) = LINK.with(|slot| slot.borrow_mut().take()) {
                    application::open(frame, link);
                }
            }
        },
    );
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
