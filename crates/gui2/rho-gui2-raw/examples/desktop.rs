//! The desktop place's picture in a window of its own, to time it.
//!
//! A desktop's pictures come over an iroh host's media transport, which
//! this window does not reach; instead it encodes a moving picture the
//! size of a desktop once, then decodes it at `--rate` pictures a second
//! on a thread of its own, the way the viewer does, and shows each in the
//! place's view.
//! Run with `RUST_LOG=rho_gui2_raw=debug` for the view's scene times, and
//! with `--features dioxus-native/log-frame-times` for the renderer's.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use clap::Parser;
use dioxus_native::prelude::*;
use dioxus_native::{Config, CustomWidgetAttr, LogicalSize, WindowAttributes};
use rho_desktop_media::FrameKind;
use rho_desktop_media::codec::{Decoder, Encoder};
use rho_desktop_proto::FrameId;
use rho_gui2_frame::{
    Address, Behaviour, CardHere, FrameView, Mode, ScreenProps, Start, System, use_frame_root,
    use_screen,
};
use rho_gui2_raw::desktop::view::View;
use rho_gui2_raw::desktop::{Live, Picture};

#[derive(Parser)]
struct Args {
    /// The desktop's size, in its pixels.
    #[arg(long, default_value_t = 2560)]
    width: usize,
    #[arg(long, default_value_t = 1600)]
    height: usize,
    /// Pictures a second.
    #[arg(long, default_value_t = 30)]
    rate: u32,
    /// Distinct pictures encoded up front and played in a loop.
    #[arg(long, default_value_t = 60)]
    pictures: usize,
}

static ARGS: OnceLock<Args> = OnceLock::new();

struct Harness;

impl System for Harness {
    fn kinds(&self) -> &'static [&'static str] {
        &["agent"]
    }

    fn screen(&self, _: &Address) -> Option<Component<ScreenProps>> {
        Some(BenchScreen)
    }

    fn css(&self) -> &'static str {
        rho_gui2_raw::CSS
    }

    fn title(&self, _: &Address) -> Option<String> {
        Some("bench · desktop".to_owned())
    }
}

#[allow(non_snake_case)]
fn BenchScreen(_: ScreenProps) -> Element {
    let generation = use_signal(|| 0u64);
    let here = use_screen(|| Behaviour::new().card(|| CardHere::Inspected));
    let mode = here.mode;
    let view = use_hook(|| {
        let (input, mut sent) = tokio::sync::mpsc::channel(256);
        let (motion, _) = tokio::sync::watch::channel(None);
        // What the app would hear goes nowhere.
        tokio::spawn(async move { while sent.recv().await.is_some() {} });
        let (live, _ended) = Live::new(input, motion);
        let live = Rc::new(RefCell::new(live));
        let view = CustomWidgetAttr::new(View::new(live.clone(), generation, mode));
        spawn(play(live, generation));
        view
    });
    rsx! {
        div { style: "position: absolute; top: 32px; left: 0; right: 0; bottom: 0;",
            object {
                style: "display: block; width: 100%; height: 100%;",
                "data": view,
                "data-generation": "{generation}",
            }
        }
        if *mode.read() == Mode::Normal {
            div { style: "position: absolute; top: 0; left: 26px; line-height: 32px; color: #888;",
                "bench · desktop"
            }
        }
    }
}

/// Decodes the encoded pictures in a loop at the rate asked, off the
/// window's thread, and shows each.
async fn play(live: Rc<RefCell<Live>>, mut generation: Signal<u64>) {
    let args = ARGS.get().expect("main sets them");
    let (width, height, rate, count) = (args.width, args.height, args.rate, args.pictures);
    let (pictures, mut shown) = futures::channel::mpsc::channel::<Picture>(1);
    std::thread::spawn(move || {
        let started = Instant::now();
        let packets = encode(width, height, count);
        eprintln!("encoded {count} pictures of {width}x{height} in {:?}", started.elapsed());
        let mut decoder = Decoder::new().expect("a decoder");
        let mut pictures = pictures;
        let period = Duration::from_secs(1) / rate.max(1);
        let mut next = Instant::now();
        let (mut decoding, mut converting, mut n) = (Duration::ZERO, Duration::ZERO, 0u32);
        for (index, packet) in packets.iter().enumerate().cycle() {
            let started = Instant::now();
            let planes = decoder.decode_planes(packet).expect("decodes").expect("a picture");
            let decoded = Instant::now();
            let id = FrameId {
                epoch: 0,
                timestamp_us: next.elapsed().as_micros() as u64 + index as u64,
            };
            let picture = Picture::convert(&planes, id, || {}).expect("converts");
            decoding += decoded - started;
            converting += decoded.elapsed();
            n += 1;
            if n == 120 {
                eprintln!(
                    "decode {:?}, convert {:?} a picture",
                    decoding / n,
                    converting / n
                );
                (decoding, converting, n) = (Duration::ZERO, Duration::ZERO, 0);
            }
            if futures::executor::block_on(futures::SinkExt::send(&mut pictures, picture)).is_err() {
                return;
            }
            next += period;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });
    while let Some(picture) = futures::StreamExt::next(&mut shown).await {
        live.borrow_mut().show(picture);
        generation += 1;
    }
}

/// A desktop-like picture that moves everywhere: coloured bands scrolling
/// under a grid of small blocks like text, a different picture each time.
fn encode(width: usize, height: usize, count: usize) -> Vec<Vec<u8>> {
    let mut encoder = Encoder::new(width, height, 8_000_000).expect("an encoder");
    let mut bgra = vec![0u8; width * height * 4];
    (0..count)
        .map(|n| {
            for y in 0..height {
                for x in 0..width {
                    let band = ((y + n * 13) / 40) % 6;
                    let text = (x / 9 + y / 24 + n) % 7 == 0 && (y % 24) > 6 && (x % 9) > 1;
                    let pixel: [u8; 4] = if text {
                        [220, 220, 220, 255]
                    } else {
                        let shade = ((x + n * 7) % 256) as u8 / 4;
                        [[40, 30, 25], [60, 40, 30], [30, 60, 40], [70, 50, 20], [30, 30, 70], [50, 20, 60]][band]
                            .map(|c: u8| c.saturating_add(shade))
                            .into_iter()
                            .chain([255])
                            .collect::<Vec<_>>()
                            .try_into()
                            .unwrap()
                    };
                    let at = (y * width + x) * 4;
                    bgra[at..at + 4].copy_from_slice(&pixel);
                }
            }
            let kind = if n == 0 { FrameKind::Key } else { FrameKind::State };
            let mut packets = encoder.encode(&bgra, kind).expect("encodes");
            packets.remove(0).data.to_vec()
        })
        .collect()
}

thread_local! {
    static START: RefCell<Option<Start>> = const { RefCell::new(None) };
}

fn app() -> Element {
    use_frame_root(|| START.with(|start| start.borrow_mut().take()).expect("main sets it"));
    rsx! { FrameView {} }
}

fn main() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();
    let _ = ARGS.set(Args::parse());
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let _entered = runtime.enter();
    let state = std::env::temp_dir().join(format!("rho-gui2-raw-{}", std::process::id()));
    std::fs::create_dir_all(&state)?;
    let db = rho_db::client::open_shared(&state)?;
    START.with(|start| {
        *start.borrow_mut() = Some(Start {
            db,
            runtime: runtime.handle().clone(),
            systems: vec![|_| Rc::new(Harness)],
            hosts: Vec::new(),
            first: Address::new("agent", "bench/desktop/bench"),
            font: rho_gui2_frame::Font {
                family: "Rho Font".into(),
                weight: 400,
            },
        })
    });
    let window = WindowAttributes::default()
        .with_title("rho raw places")
        .with_surface_size(LogicalSize::new(1280.0, 832.0));
    dioxus_native::launch_cfg(
        app,
        Vec::new(),
        vec![Box::new(Config::new().with_window_attributes(window))],
    );
    drop(runtime);
    Ok(())
}
