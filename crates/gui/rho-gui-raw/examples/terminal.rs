//! The terminal place in a window of its own, to try it and time it.
//!
//! Against a host: `--attach lab=local:/run/user/1000/rho --agent eng-xxxx
//! --terminal 7` opens `agent:eng-xxxx/term/7` there (starting it when it
//! does not run). With `--bench scroll` or `--bench redraw` a host in this
//! process streams a synthetic terminal instead: a log scrolling a line
//! per update, or every row repainted on every update, the way a full
//! screen program redraws.
//! Run with `RUST_LOG=rho_gui_raw=debug` for the grid's scene times.

use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use dioxus_native::prelude::*;
use dioxus_native::{Config, LogicalSize, WindowAttributes};
use rho_agent_hosts::{HostId, HostSpec, Link};
use rho_gui_frame::{Address, Frame, FrameView, Mode, ScreenProps, Start, System, use_frame_root};
use rho_gui_raw::{TerminalPlace, TerminalScreen};

#[derive(Parser)]
struct Args {
    /// The host, as `<name>=<target>` (see rho-gui --attach).
    #[arg(long)]
    attach: Option<String>,
    /// The agent whose workset runs the terminal.
    #[arg(long)]
    agent: Option<String>,
    #[arg(long, default_value_t = 0)]
    terminal: u64,
    /// A synthetic terminal from a host in this process.
    #[arg(long)]
    bench: Option<Bench>,
    /// Updates a second the synthetic terminal sends.
    #[arg(long, default_value_t = 60)]
    rate: u32,
}

#[derive(Clone, Copy, ValueEnum)]
enum Bench {
    Scroll,
    Redraw,
}

static BENCH: OnceLock<(Link, Bench, u32)> = OnceLock::new();
static FIRST: OnceLock<Address> = OnceLock::new();

thread_local! {
    static FONTS: std::cell::RefCell<Option<blitz_dom::FontContext>> =
        const { std::cell::RefCell::new(None) };
}

/// Owns the one terminal address the window opens, on the first host.
struct Harness {
    frame: Frame,
}

impl System for Harness {
    fn kinds(&self) -> &'static [&'static str] {
        &["agent"]
    }

    fn screen(&self, _: &Address) -> Option<Component<ScreenProps>> {
        Some(if BENCH.get().is_some() {
            BenchScreen
        } else {
            TerminalScreen
        })
    }

    fn css(&self) -> &'static str {
        rho_gui_raw::CSS
    }

    fn face(&self, _: &Address, mode: Mode) -> Option<&'static str> {
        (mode == Mode::Normal).then_some(rho_gui_raw::TERMINAL_FACE)
    }

    fn title(&self, address: &Address) -> Option<String> {
        Some(format!("harness · {}", address.rest()))
    }

    fn host(&self, _: &Address) -> Option<HostId> {
        self.frame.hosts().first().map(|host| host.id)
    }
}

#[allow(non_snake_case)]
fn BenchScreen(_: ScreenProps) -> Element {
    let (link, _, _) = BENCH.get().expect("bench mode");
    rsx! {
        TerminalPlace {
            link: Some(rho_gui_raw::LinkHandle(link.clone())),
            agent: "bench".to_owned(),
            terminal: 0,
            title: Some("bench · term 0".to_owned()),
        }
    }
}

thread_local! {
    static START: std::cell::RefCell<Option<Start>> = const { std::cell::RefCell::new(None) };
}

fn app() -> Element {
    use_context_provider(|| {
        rho_gui_editor::Fonts(
            FONTS
                .with(|fonts| fonts.borrow_mut().take())
                .expect("main sets the fonts"),
        )
    });
    use_frame_root(rho_gui_editor::use_prompt_line(), || {
        START
            .with(|start| start.borrow_mut().take())
            .expect("main sets it")
    });
    rsx! { FrameView {} }
}

fn main() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();
    let args = Args::parse();
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    // The in-process host's stream pumps spawn on tokio from the window's
    // thread.
    let _entered = runtime.enter();
    let state = tempdir();
    let db = rho_db::client::open_shared(&state)?;
    let mut hosts = Vec::new();
    let agent = match args.bench {
        Some(bench) => {
            let link = Link::detached();
            let streams = link.connect_in_process();
            runtime.spawn(synthetic::host(streams, bench, args.rate));
            let _ = BENCH.set((link, bench, args.rate));
            "eng-0000".to_owned()
        }
        None => {
            let attach = args.attach.as_deref().expect("--attach or --bench");
            hosts.push(HostSpec::parse(attach, "rho").map_err(|error| anyhow::anyhow!("{error}"))?);
            args.agent.clone().expect("--agent")
        }
    };
    let first = Address::new("agent", format!("{agent}/term/{}", args.terminal));
    let _ = FIRST.set(first.clone());
    START.with(|start| {
        *start.borrow_mut() = Some(Start {
            attention: rho_ledger::attention::Attention::open(db.clone()),
            db,
            runtime: runtime.handle().clone(),
            systems: vec![|frame| Rc::new(Harness { frame })],
            hosts,
            first,
            font: rho_gui_frame::Font {
                family: "Rho Font".into(),
                weight: 400,
            },
            theme: rho_gui_frame::Theme::OkSolarP3,
        })
    });
    // The system's fonts and Lilex, as rho-gui's window has them.
    let mut font_ctx = blitz_dom::FontContext {
        source_cache: parley::fontique::SourceCache::new_shared(),
        collection: parley::fontique::Collection::new(parley::fontique::CollectionOptions {
            shared: false,
            system_fonts: true,
        }),
    };
    for font in rho_gui_raw::TERMINAL_FONTS {
        font_ctx.collection.register_fonts(
            parley::fontique::Blob::new(std::sync::Arc::new(font.to_vec()) as _),
            None,
        );
    }
    FONTS.with(|fonts| *fonts.borrow_mut() = Some(font_ctx.clone()));
    let window = WindowAttributes::default()
        .with_title("rho raw places")
        .with_surface_size(LogicalSize::new(1280.0, 832.0));
    dioxus_native::launch_cfg(
        app,
        Vec::new(),
        vec![Box::new(
            Config::new()
                .with_window_attributes(window)
                .with_font_ctx(font_ctx),
        )],
    );
    rho_agent_hosts::connection::close();
    drop(runtime);
    Ok(())
}

fn tempdir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rho-gui-raw-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a temporary state directory");
    dir
}

mod synthetic {
    use futures::{SinkExt as _, StreamExt as _};
    use rho_rpc::protocol::{Answer, Opened, read_frame, write_frame};
    use rho_terminal::protocol::{
        Open, Request, TermCell, TermCellFlags, TermClientFrame, TermColor, TermCursor,
        TermCursorShape, TermRow, TermScreen, TermServerFrame, TerminalInfo,
    };

    use super::*;

    /// Answers the window's terminal streams the way an agent host does,
    /// with a terminal whose output it makes up.
    pub async fn host(mut streams: rho_agent_hosts::InProcessHost, bench: Bench, rate: u32) {
        while let Some(mut stream) = streams.recv().await {
            tokio::spawn(async move {
                let open: rho_rpc::protocol::Open = read_frame(&mut stream).await?;
                match open.unpack::<Open>()? {
                    Open::Request(Request::TerminalList(_)) => {
                        write_frame(&mut stream, &Answer::from(Ok(Vec::<TerminalInfo>::new())))
                            .await?;
                    }
                    // The window here lists no terminals beside a thread.
                    Open::Running => {}
                    Open::Terminal { cols, rows, .. } => {
                        write_frame(&mut stream, &Opened::Ready).await?;
                        let channel = stream.into_channel::<TermServerFrame, TermClientFrame>(
                            rho_rpc::ChannelConfig {
                                tx_limit: rho_rpc::protocol::MAX_FRAME_LEN,
                                rx_limit: rho_rpc::protocol::MAX_FRAME_LEN,
                                tx_capacity: 64,
                                rx_capacity: 256,
                            },
                        );
                        let (frames, input, _task) = channel.into_parts();
                        run(frames, input, bench, rate, cols, rows).await;
                    }
                }
                anyhow::Ok(())
            });
        }
    }

    async fn run(
        mut frames: futures::channel::mpsc::Sender<TermServerFrame>,
        mut input: futures::channel::mpsc::Receiver<anyhow::Result<TermClientFrame>>,
        bench: Bench,
        rate: u32,
        mut cols: u16,
        mut rows: u16,
    ) {
        let mut tick = tokio::time::interval(Duration::from_secs(1) / rate.max(1));
        let mut n: u64 = 0;
        let mut screen: Vec<TermRow> = (0..rows).map(|row| line(row as u64, cols)).collect();
        let _ = frames
            .send(TermServerFrame::Snapshot(snapshot(&screen, cols)))
            .await;
        let _ = frames
            .send(TermServerFrame::Title("synthetic".to_owned()))
            .await;
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    n += 1;
                    let frame = match bench {
                        Bench::Scroll => {
                            let gone = screen.remove(0);
                            screen.push(line(n + u64::from(rows), cols));
                            let _ = frames.send(TermServerFrame::History { lines: vec![gone], lost: 0 }).await;
                            TermServerFrame::Snapshot(snapshot(&screen, cols))
                        }
                        Bench::Redraw => {
                            screen = (0..rows).map(|row| line(n * 7 + u64::from(row), cols)).collect();
                            TermServerFrame::Screen {
                                rows: screen.iter().cloned().enumerate().map(|(i, row)| (i as u16, row)).collect(),
                                cursor: cursor(rows),
                                application_scroll: true,
                            }
                        }
                    };
                    if frames.send(frame).await.is_err() {
                        return;
                    }
                }
                frame = input.next() => match frame {
                    Some(Ok(TermClientFrame::Resize { cols: c, rows: r })) => {
                        cols = c;
                        rows = r;
                        screen = (0..rows).map(|row| line(n + row as u64, cols)).collect();
                        let _ = frames.send(TermServerFrame::Snapshot(snapshot(&screen, cols))).await;
                    }
                    Some(Ok(_)) => {}
                    _ => return,
                }
            }
        }
    }

    fn cursor(rows: u16) -> TermCursor {
        TermCursor {
            row: rows.saturating_sub(1),
            col: 2,
            visible: true,
            shape: TermCursorShape::Block,
        }
    }

    fn snapshot(screen: &[TermRow], cols: u16) -> TermScreen {
        TermScreen {
            cols,
            rows: screen.to_vec(),
            cursor: cursor(screen.len() as u16),
            application_scroll: false,
        }
    }

    /// A full line of a colourful log, different for every `n`.
    fn line(n: u64, cols: u16) -> TermRow {
        const WORDS: [&str; 8] = [
            "compile",
            "rho-gui",
            "warning:",
            "ok",
            "src/lib.rs:42",
            "→",
            "frame",
            "τ=0.25",
        ];
        let mut cells = Vec::with_capacity(usize::from(cols));
        let mut word = n as usize;
        while cells.len() < usize::from(cols) {
            let text = WORDS[word % WORDS.len()];
            let fg = match word % 5 {
                0 => TermColor::Foreground,
                1 => TermColor::Indexed(1 + (word % 7) as u8),
                2 => TermColor::Indexed(9 + (word % 6) as u8),
                3 => TermColor::Indexed(16 + (word * 37 % 216) as u8),
                _ => TermColor::Rgb((word * 50) as u8, 200, (word * 90) as u8),
            };
            let flags = match word % 9 {
                0 => TermCellFlags::BOLD,
                4 => TermCellFlags::ITALIC,
                7 => TermCellFlags::UNDERLINE,
                _ => 0,
            };
            let bg = if word % 11 == 3 {
                TermColor::Indexed(4)
            } else {
                TermColor::Background
            };
            for c in text.chars().chain([' ']) {
                if cells.len() == usize::from(cols) {
                    break;
                }
                cells.push(TermCell {
                    c,
                    extra: None,
                    fg,
                    bg,
                    flags,
                });
            }
            word += 1;
        }
        TermRow { cells }
    }
}
