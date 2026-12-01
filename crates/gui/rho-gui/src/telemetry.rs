//! Where a slow frame goes.
//!
//! Always on and bounded: what Blitz's shell measures of each frame
//! (resolving the document, then painting it, and how long since the
//! event or poll that asked for it) and of the work between frames (each
//! window event, each poll of the Dioxus document), the screens the user
//! was on and when, which renderer draws and why, and a rolling CPU
//! profile of the last seconds. They cost little and are what a report
//! from the user's own device is made of. The command `upload performance
//! report` sends a snapshot of them to an attached host, which stores it
//! in its state directory. `--cpu-profile FILE` writes one whole run to a
//! file instead, for a rig.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use base64::Engine as _;
use blitz_shell::timing::{FrameTiming, WorkKind, WorkTiming};
use dioxus_native::prelude::spawn;
use rho_gui_desk::{Ranked, Woke};
use rho_gui_frame::{Address, Command, Frame, ScreenProps, Spelling, System};

use crate::renderer::Choice;

/// Seconds a rolling segment covers before the next starts.
const ROLLING_PERIOD: Duration = Duration::from_secs(2);
/// Disk the rolling profile may hold, and so the most a report carries.
const ROLLING_BUDGET: u64 = 8 * 1024 * 1024;
/// Segments a report takes: the newest, about half a minute.
const SNAPSHOT_SEGMENTS: usize = 16;
/// Samples a second while always on. A frame is milliseconds, so fewer
/// would see one in ten; more costs the slow device the report is about.
const PASSIVE_HZ: u64 = 250;
/// Samples a second under `--cpu-profile`, on a rig.
const RIG_HZ: u64 = 1000;
/// The newest frames and pieces of work a report carries.
const KEPT_FRAMES: usize = 8192;
const KEPT_WORK: usize = 8192;
/// The newest ranks of the desk a report carries: a rank is at most
/// every quarter second, so this is a quarter of an hour at the busiest.
const KEPT_RANKS: usize = 4096;
/// The newest screens a report carries. The user changes screen by hand,
/// so this reaches back further than the frames do.
const KEPT_SCREENS: usize = 1024;

static STARTED: OnceLock<Instant> = OnceLock::new();
static RECORD: Mutex<Record> = Mutex::new(Record {
    frames: VecDeque::new(),
    frames_pushed: 0,
    work: VecDeque::new(),
    work_pushed: 0,
    screens: VecDeque::new(),
    ranks: VecDeque::new(),
    ranks_pushed: 0,
    renderer: None,
    keep_all: false,
    tid: None,
});
/// The rolling CPU profile, which a report takes the newest of.
static ROLLING: Mutex<Option<Rolling>> = Mutex::new(None);

/// What the shell said, newest last.
struct Record {
    frames: VecDeque<FrameTiming>,
    /// How many frames were ever recorded, against those kept: a total
    /// over an unknown window misleads.
    frames_pushed: u64,
    work: VecDeque<WorkTiming>,
    work_pushed: u64,
    /// The screen in view from each time on: what a frame or a poll
    /// after it was drawing or running for.
    screens: VecDeque<(Instant, Address)>,
    /// Each rank of the desk: what woke it, and its cost.
    ranks: VecDeque<Ranked>,
    ranks_pushed: u64,
    renderer: Option<RendererRecord>,
    /// A rig keeps the whole run.
    keep_all: bool,
    /// The thread the shell measures on, so its spans land on its CPU
    /// samples.
    tid: Option<u64>,
}

impl Record {
    fn push_frame(&mut self, frame: FrameTiming) {
        self.tid.get_or_insert_with(rho_profiling::current_tid);
        if !self.keep_all && self.frames.len() == KEPT_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
        self.frames_pushed += 1;
    }

    fn push_work(&mut self, work: WorkTiming) {
        if !self.keep_all && self.work.len() == KEPT_WORK {
            self.work.pop_front();
        }
        self.work.push_back(work);
        self.work_pushed += 1;
    }

    fn push_rank(&mut self, rank: Ranked) {
        if !self.keep_all && self.ranks.len() == KEPT_RANKS {
            self.ranks.pop_front();
        }
        self.ranks.push_back(rank);
        self.ranks_pushed += 1;
    }

    fn push_screen(&mut self, at: Instant, address: Option<Address>) {
        let Some(address) = address else {
            return;
        };
        if self
            .screens
            .back()
            .is_some_and(|(_, last)| *last == address)
        {
            return;
        }
        if !self.keep_all && self.screens.len() == KEPT_SCREENS {
            self.screens.pop_front();
        }
        self.screens.push_back((at, address));
    }
}

/// The desk ranked its hand ([`rho_gui_desk::make`]).
pub fn ranked(rank: Ranked) {
    RECORD.lock().unwrap().push_rank(rank);
}

/// The screen in view is now `address`, as the frame says
/// (`Frame::here`).
pub fn shown(address: Option<Address>) {
    RECORD.lock().unwrap().push_screen(Instant::now(), address);
}

/// The renderer [`crate::renderer::choose`] picked.
pub fn chose(choice: &Choice) {
    RECORD.lock().unwrap().renderer = Some(RendererRecord {
        renderer: format!("{:?}", choice.renderer()),
        why: choice.to_string(),
        adapter: choice.adapter().map(|adapter| AdapterRecord {
            name: adapter.name.clone(),
            device_type: format!("{:?}", adapter.device_type),
            backend: adapter.backend.clone(),
        }),
    });
}

struct Observer;

impl blitz_shell::timing::Observer for Observer {
    fn frame(&self, frame: &FrameTiming) {
        RECORD.lock().unwrap().push_frame(*frame);
    }

    fn work(&self, work: &WorkTiming) {
        RECORD.lock().unwrap().push_work(*work);
    }
}

struct Rolling {
    profiler: rho_profiling::CpuProfiler,
    _directory: tempfile::TempDir,
}

/// The measuring, from [`start`] until the window is gone.
pub struct Running {
    /// `--cpu-profile`'s, which holds the one Dial9 recorder a process
    /// has; the rolling profile runs only without it.
    rig: Option<rho_profiling::CpuProfiler>,
}

/// Starts measuring, before the window opens.
pub fn start(cpu_profile: Option<PathBuf>) -> Result<Running> {
    STARTED.get_or_init(Instant::now);
    let rig = match cpu_profile {
        Some(path) => {
            RECORD.lock().unwrap().keep_all = true;
            Some(rho_profiling::CpuProfiler::start_at(path, RIG_HZ)?)
        }
        None => {
            match start_rolling() {
                Ok(rolling) => *ROLLING.lock().unwrap() = Some(rolling),
                Err(error) => tracing::warn!(%error, "the rolling GUI CPU profile is unavailable"),
            }
            None
        }
    };
    blitz_shell::timing::observe(Observer);
    Ok(Running { rig })
}

fn start_rolling() -> Result<Rolling> {
    let directory = tempfile::Builder::new().prefix("rho-gui-cpu-").tempdir()?;
    let profiler = rho_profiling::CpuProfiler::start_rolling(
        directory.path(),
        ROLLING_PERIOD,
        ROLLING_BUDGET,
        PASSIVE_HZ,
    )?;
    Ok(Rolling {
        profiler,
        _directory: directory,
    })
}

impl Running {
    /// Stops the profile, once the window is gone: a rig's is written,
    /// with the frames on its timeline and as JSON beside it, and the
    /// desk's ranks beside that.
    pub fn finish(self) -> Result<()> {
        if let Some(rolling) = ROLLING.lock().unwrap().take() {
            rolling
                .profiler
                .shutdown()
                .context("stop the rolling GUI CPU profile")?;
        }
        let Some(cpu) = self.rig else {
            return Ok(());
        };
        let started = *STARTED.get_or_init(Instant::now);
        let (frames, work, ranks, tid) = {
            let record = RECORD.lock().unwrap();
            (
                Vec::from(record.frames.clone()),
                Vec::from(record.work.clone()),
                record
                    .ranks
                    .iter()
                    .map(|rank| rank_record(rank, started))
                    .collect::<Vec<_>>(),
                record.tid.unwrap_or_else(rho_profiling::current_tid),
            )
        };
        let frames_path = rho_profiling::sidecar_path(cpu.path(), ".frames.json");
        write_json(&frames_path, &frame_profile(&frames, started))?;
        write_json(
            &rho_profiling::sidecar_path(cpu.path(), ".ranks.json"),
            &ranks,
        )?;
        let cpu_path = cpu.finish_with_gui_spans(spans(&frames, &work, tid))?;
        eprintln!(
            "rho-gui: wrote CPU profile to {}, frames to {}",
            cpu_path.display(),
            frames_path.display()
        );
        Ok(())
    }
}

/// The report: what the record and the rolling profile hold now, as JSON.
fn snapshot() -> Result<Vec<u8>> {
    let started = *STARTED.get_or_init(Instant::now);
    let cpu_profile = ROLLING
        .lock()
        .unwrap()
        .as_ref()
        .map(|rolling| rolling.profiler.snapshot_segments(SNAPSHOT_SEGMENTS))
        .transpose()?
        .map(|segments| CpuProfileSnapshot {
            sampling_hz: PASSIVE_HZ,
            tail_unsealed: segments.tail_unsealed,
            format: "dial9-trace",
            encoding: "base64; a segment starting with 1f8b is gzip",
            segments: segments
                .segments
                .iter()
                .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes))
                .collect(),
        });
    let (frames, frames_pushed, work, work_pushed, screens, ranks, ranks_pushed, renderer) = {
        let record = RECORD.lock().unwrap();
        (
            record
                .frames
                .iter()
                .map(|frame| frame_record(frame, started))
                .collect(),
            record.frames_pushed,
            record
                .work
                .iter()
                .map(|work| work_record(work, started))
                .collect(),
            record.work_pushed,
            record
                .screens
                .iter()
                .map(|(at, address)| ScreenRecord {
                    at_ms: ms(at.saturating_duration_since(started)),
                    address: address.to_string(),
                })
                .collect(),
            record
                .ranks
                .iter()
                .map(|rank| rank_record(rank, started))
                .collect(),
            record.ranks_pushed,
            record.renderer.clone(),
        )
    };
    let snapshot = Snapshot {
        schema: "rho-gui-telemetry",
        version: 6,
        captured_unix_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
        build: BuildInfo {
            version: env!("CARGO_PKG_VERSION"),
            debug_assertions: cfg!(debug_assertions),
            arch: std::env::consts::ARCH,
            os: std::env::consts::OS,
        },
        uptime_ms: ms(started.elapsed()),
        executable: std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        maps: std::fs::read_to_string("/proc/self/maps").unwrap_or_default(),
        renderer,
        cpu_profile,
        frames,
        frames_pushed,
        work,
        work_pushed,
        screens,
        ranks,
        ranks_pushed,
    };
    serde_json::to_vec(&snapshot).context("encode the performance snapshot")
}

#[derive(serde::Serialize)]
struct Snapshot {
    schema: &'static str,
    /// 6: with the desk's ranks; 5: with the screens and the renderer;
    /// 4: Blitz's frames and work;
    /// 3 and before were GPUI's rings.
    version: u32,
    captured_unix_ms: u64,
    build: BuildInfo,
    uptime_ms: f64,
    executable: String,
    /// `/proc/self/maps`: what symbolizes the profile's addresses against
    /// the build's debug info when the device could not.
    maps: String,
    /// `None` before the renderer is chosen.
    renderer: Option<RendererRecord>,
    cpu_profile: Option<CpuProfileSnapshot>,
    frames: Vec<FrameRecord>,
    frames_pushed: u64,
    work: Vec<WorkRecord>,
    work_pushed: u64,
    screens: Vec<ScreenRecord>,
    ranks: Vec<RankRecord>,
    ranks_pushed: u64,
}

/// What the renderer was chosen at start from. The GPU renderer can still
/// fail to present to the window once it opens and draw on the CPU; that
/// shows only in the log.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
struct RendererRecord {
    /// `VelloGpu` or `VelloCpu`.
    renderer: String,
    why: String,
    /// The device wgpu found; none when forced or when it found none.
    adapter: Option<AdapterRecord>,
}

#[derive(serde::Serialize, Clone, Debug, PartialEq)]
struct AdapterRecord {
    name: String,
    device_type: String,
    backend: String,
}

#[derive(serde::Serialize, Debug, PartialEq)]
struct ScreenRecord {
    /// Since rho-gui started; it stays in view until the next.
    at_ms: f64,
    address: String,
}

#[derive(serde::Serialize)]
struct BuildInfo {
    version: &'static str,
    debug_assertions: bool,
    arch: &'static str,
    os: &'static str,
}

#[derive(serde::Serialize)]
struct CpuProfileSnapshot {
    sampling_hz: u64,
    tail_unsealed: bool,
    format: &'static str,
    encoding: &'static str,
    segments: Vec<String>,
}

#[derive(serde::Serialize, Debug, PartialEq)]
struct FrameRecord {
    /// Since rho-gui started.
    at_ms: f64,
    /// From the event or poll that asked for the frame to its end; none
    /// for a frame the windowing system asked for alone.
    latency_ms: Option<f64>,
    /// Styles and layout.
    resolve_ms: f64,
    /// Of `resolve_ms`, restyling.
    style_ms: f64,
    /// Of `resolve_ms`, box construction and layout.
    layout_ms: f64,
    paint_ms: f64,
    /// Of `paint_ms`, by stage, from a renderer that measures it.
    paint: Option<PaintRecord>,
    /// A hidden window, or a document waiting on a resource, only resolves.
    painted: bool,
}

#[derive(serde::Serialize, Debug, PartialEq)]
struct PaintRecord {
    record_ms: f64,
    raster_ms: f64,
    /// None when the frame changed nothing, so nothing was presented.
    shown: Option<ShownRecord>,
}

#[derive(serde::Serialize, Debug, PartialEq)]
struct ShownRecord {
    /// Waiting for a buffer, which the compositor may hold.
    buffer_ms: f64,
    copy_ms: f64,
    present_ms: f64,
    damage_rects: u32,
    damage_pixels: u64,
}

#[derive(serde::Serialize, Debug, PartialEq)]
struct WorkRecord {
    at_ms: f64,
    ms: f64,
    /// `event` or `poll`.
    kind: &'static str,
}

/// One rank of the desk: what moved since the last, each system by its
/// kinds (`threads/thread/unsent/note/labeled`), `rank` for what the rank
/// itself read, `clock` for its timer, `start` for the first.
#[derive(serde::Serialize, Debug, PartialEq)]
struct RankRecord {
    at_ms: f64,
    woke: Vec<String>,
    claimed_ms: f64,
    ranked_ms: f64,
    heard_ms: f64,
}

fn rank_record(rank: &Ranked, started: Instant) -> RankRecord {
    RankRecord {
        at_ms: ms(rank.at.saturating_duration_since(started)),
        woke: rank
            .woke
            .iter()
            .map(|woke| match woke {
                Woke::Start => "start".to_owned(),
                Woke::System(kinds) => kinds.join("/"),
                Woke::Rank => "rank".to_owned(),
                Woke::Clock => "clock".to_owned(),
            })
            .collect(),
        claimed_ms: ms(rank.claimed),
        ranked_ms: ms(rank.ranked),
        heard_ms: ms(rank.heard),
    }
}

fn frame_record(frame: &FrameTiming, started: Instant) -> FrameRecord {
    FrameRecord {
        at_ms: ms(frame.start.saturating_duration_since(started)),
        latency_ms: frame
            .requested
            .map(|requested| ms(frame.end.saturating_duration_since(requested))),
        resolve_ms: ms(frame.resolved.saturating_duration_since(frame.start)),
        style_ms: ms(frame.resolve.style),
        layout_ms: ms(frame.resolve.layout),
        paint_ms: ms(frame.end.saturating_duration_since(frame.resolved)),
        paint: frame.paint.map(|paint| PaintRecord {
            record_ms: ms(paint.record),
            raster_ms: ms(paint.raster),
            shown: paint.shown.map(|shown| ShownRecord {
                buffer_ms: ms(shown.buffer),
                copy_ms: ms(shown.copy),
                present_ms: ms(shown.present),
                damage_rects: shown.damage_rects,
                damage_pixels: shown.damage_pixels,
            }),
        }),
        painted: frame.painted,
    }
}

fn work_record(work: &WorkTiming, started: Instant) -> WorkRecord {
    WorkRecord {
        at_ms: ms(work.start.saturating_duration_since(started)),
        ms: ms(work.end.saturating_duration_since(work.start)),
        kind: match work.kind {
            WorkKind::Event => "event",
            WorkKind::Poll => "poll",
        },
    }
}

/// A rig's frames, as JSON beside its CPU profile.
#[derive(serde::Serialize)]
struct FrameProfile {
    frame_count: usize,
    /// Frames whose resolve and paint took longer than a 60 Hz frame.
    over_16ms: usize,
    latency_ms: Distribution,
    resolve_ms: Distribution,
    style_ms: Distribution,
    layout_ms: Distribution,
    paint_ms: Distribution,
    /// Of the painted frames that measured it.
    raster_ms: Distribution,
    /// Of the frames presented.
    buffer_ms: Distribution,
    present_ms: Distribution,
    frames: Vec<FrameRecord>,
}

#[derive(serde::Serialize, Default, Debug, PartialEq)]
struct Distribution {
    p50: f64,
    p90: f64,
    p99: f64,
    max: f64,
}

fn frame_profile(frames: &[FrameTiming], started: Instant) -> FrameProfile {
    let records: Vec<FrameRecord> = frames
        .iter()
        .map(|frame| frame_record(frame, started))
        .collect();
    FrameProfile {
        frame_count: records.len(),
        over_16ms: records
            .iter()
            .filter(|frame| frame.resolve_ms + frame.paint_ms > 16.0)
            .count(),
        latency_ms: distribution(records.iter().filter_map(|frame| frame.latency_ms)),
        resolve_ms: distribution(records.iter().map(|frame| frame.resolve_ms)),
        style_ms: distribution(records.iter().map(|frame| frame.style_ms)),
        layout_ms: distribution(records.iter().map(|frame| frame.layout_ms)),
        paint_ms: distribution(records.iter().map(|frame| frame.paint_ms)),
        raster_ms: distribution(
            records
                .iter()
                .filter_map(|frame| Some(frame.paint.as_ref()?.raster_ms)),
        ),
        buffer_ms: distribution(shown_frames(&records).map(|shown| shown.buffer_ms)),
        present_ms: distribution(shown_frames(&records).map(|shown| shown.present_ms)),
        frames: records,
    }
}

fn shown_frames(records: &[FrameRecord]) -> impl Iterator<Item = &ShownRecord> {
    records
        .iter()
        .filter_map(|frame| frame.paint.as_ref()?.shown.as_ref())
}

fn distribution(values: impl Iterator<Item = f64>) -> Distribution {
    let mut values: Vec<f64> = values.collect();
    if values.is_empty() {
        return Distribution::default();
    }
    values.sort_by(f64::total_cmp);
    let at = |fraction: f64| values[((values.len() - 1) as f64 * fraction).round() as usize];
    Distribution {
        p50: at(0.5),
        p90: at(0.9),
        p99: at(0.99),
        max: values[values.len() - 1],
    }
}

/// The frames and the work between them on the CPU timeline. Work
/// carries the number of the frame it came before.
fn spans(frames: &[FrameTiming], work: &[WorkTiming], tid: u64) -> Vec<rho_profiling::GuiSpan> {
    use rho_profiling::{GuiSpan, GuiSpanKind};
    let mut spans = Vec::with_capacity(frames.len() * 3 + work.len());
    for (number, frame) in frames.iter().enumerate() {
        let span = |kind, start, end| GuiSpan {
            kind,
            start,
            end,
            tid,
            frame: number as u64,
        };
        if let Some(requested) = frame.requested {
            spans.push(span(GuiSpanKind::Latency, requested, frame.end));
        }
        spans.push(span(GuiSpanKind::Resolve, frame.start, frame.resolved));
        if frame.painted {
            spans.push(span(GuiSpanKind::Paint, frame.resolved, frame.end));
        }
        // A paint's stages run one after another from its start.
        if let Some(paint) = frame.paint {
            let mut at = frame.resolved;
            let mut stage = |kind, took| {
                spans.push(span(kind, at, at + took));
                at += took;
            };
            stage(GuiSpanKind::Record, paint.record);
            stage(GuiSpanKind::Raster, paint.raster);
            if let Some(shown) = paint.shown {
                stage(GuiSpanKind::Buffer, shown.buffer);
                stage(GuiSpanKind::Copy, shown.copy);
                stage(GuiSpanKind::Present, shown.present);
            }
        }
    }
    for work in work {
        let next_frame = frames.partition_point(|frame| frame.start < work.start);
        spans.push(GuiSpan {
            kind: match work.kind {
                WorkKind::Event => GuiSpanKind::Event,
                WorkKind::Poll => GuiSpanKind::Poll,
            },
            start: work.start,
            end: work.end,
            tid,
            frame: next_frame as u64,
        });
    }
    spans
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("create {}", path.display()))?;
    serde_json::to_writer_pretty(std::io::BufWriter::new(file), value)
        .with_context(|| format!("write {}", path.display()))
}

/// Its commands' spellings, ranked with every other system's.
#[cfg(test)]
pub static SPELLINGS: &[&Spelling] = &[&UPLOAD_PERFORMANCE_REPORT];

static UPLOAD_PERFORMANCE_REPORT: Spelling = Spelling {
    name: "upload performance report",
    aliases: &[
        ("slow", 7),
        ("lag", 7),
        ("report performance", 9),
        ("profile", 6),
        ("bug report", 4),
    ],
    argument: None,
};

/// The command that sends a report; it owns no places.
struct Telemetry;

pub fn make(_frame: Frame) -> Rc<dyn System> {
    Rc::new(Telemetry)
}

impl System for Telemetry {
    fn kinds(&self) -> &'static [&'static str] {
        &[]
    }

    fn screen(&self, _address: &Address) -> Option<dioxus_native::prelude::Component<ScreenProps>> {
        None
    }

    fn commands(&self, _frame: Frame) -> Vec<Command> {
        vec![Command::new(&UPLOAD_PERFORMANCE_REPORT, |frame, _, _| {
            upload(frame)
        })]
    }
}

/// Sends a report to the first attached host. The report is taken and
/// sent off the window's thread: it is the window being slow that it is
/// about.
fn upload(frame: Frame) {
    let Some((name, link)) = frame
        .hosts()
        .into_iter()
        .find_map(|host| Some((host.name, frame.link(host.id)?)))
    else {
        return frame.echo("performance report: no host is attached");
    };
    frame.echo(format!("uploading a performance report to {name}…"));
    let sent = frame.runtime().spawn(async move {
        let snapshot = snapshot()?;
        let kib = snapshot.len() / 1024;
        let path = link.upload_gui_telemetry(snapshot).await?;
        anyhow::Ok((kib, path))
    });
    spawn(async move {
        match sent.await {
            Ok(Ok((kib, path))) => frame.echo(format!(
                "performance report ({kib} KiB) stored on {name} at {path}"
            )),
            Ok(Err(error)) => frame.echo(format!("performance report to {name} failed: {error:#}")),
            Err(_) => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use blitz_shell::timing::{PaintTiming, ResolveTiming, ShownTiming};

    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn a_frame_reads_as_its_stages_and_the_wait_since_it_was_asked_for() {
        let t = Instant::now();
        let frame = FrameTiming {
            requested: Some(at(t, 100)),
            start: at(t, 104),
            resolved: at(t, 110),
            resolve: ResolveTiming {
                style: Duration::from_millis(2),
                layout: Duration::from_millis(3),
            },
            end: at(t, 113),
            painted: true,
            paint: None,
        };
        assert_eq!(
            frame_record(&frame, t),
            FrameRecord {
                at_ms: 104.0,
                latency_ms: Some(13.0),
                resolve_ms: 6.0,
                style_ms: 2.0,
                layout_ms: 3.0,
                paint_ms: 3.0,
                painted: true,
                paint: None,
            }
        );
    }

    /// A paint's stages follow one another from its start; a frame that
    /// changed nothing was drawn but has no stages of showing.
    #[test]
    fn a_paint_reads_as_its_stages_one_after_another() {
        let t = Instant::now();
        let paint = |shown| FrameTiming {
            requested: None,
            start: at(t, 10),
            resolved: at(t, 12),
            resolve: ResolveTiming::default(),
            end: at(t, 30),
            painted: true,
            paint: Some(PaintTiming {
                record: Duration::from_millis(1),
                raster: Duration::from_millis(4),
                shown,
            }),
        };
        let shown = ShownTiming {
            buffer: Duration::from_millis(6),
            copy: Duration::from_millis(2),
            present: Duration::from_millis(3),
            damage_rects: 2,
            damage_pixels: 5000,
        };
        let stages = |frame| -> Vec<_> {
            spans(&[frame], &[], 9)
                .into_iter()
                .filter(|span| {
                    !matches!(
                        span.kind,
                        rho_profiling::GuiSpanKind::Resolve | rho_profiling::GuiSpanKind::Paint
                    )
                })
                .map(|span| (span.kind, ms(span.start - t), ms(span.end - span.start)))
                .collect()
        };
        use rho_profiling::GuiSpanKind::*;
        assert_eq!(
            stages(paint(Some(shown))),
            [
                (Record, 12.0, 1.0),
                (Raster, 13.0, 4.0),
                (Buffer, 17.0, 6.0),
                (Copy, 23.0, 2.0),
                (Present, 25.0, 3.0),
            ]
        );
        assert_eq!(
            stages(paint(None)),
            [(Record, 12.0, 1.0), (Raster, 13.0, 4.0)]
        );
        assert_eq!(
            frame_record(&paint(Some(shown)), t).paint,
            Some(PaintRecord {
                record_ms: 1.0,
                raster_ms: 4.0,
                shown: Some(ShownRecord {
                    buffer_ms: 6.0,
                    copy_ms: 2.0,
                    present_ms: 3.0,
                    damage_rects: 2,
                    damage_pixels: 5000,
                }),
            })
        );
    }

    #[test]
    fn work_lands_on_the_frame_it_came_before_and_an_unpainted_frame_has_no_paint() {
        let t = Instant::now();
        let frames = [
            FrameTiming {
                requested: None,
                start: at(t, 10),
                resolved: at(t, 12),
                resolve: ResolveTiming::default(),
                end: at(t, 15),
                painted: true,
                paint: None,
            },
            FrameTiming {
                requested: Some(at(t, 20)),
                start: at(t, 30),
                resolved: at(t, 31),
                resolve: ResolveTiming::default(),
                end: at(t, 31),
                painted: false,
                paint: None,
            },
        ];
        let work = [
            WorkTiming {
                kind: WorkKind::Event,
                start: at(t, 20),
                end: at(t, 22),
            },
            WorkTiming {
                kind: WorkKind::Poll,
                start: at(t, 40),
                end: at(t, 41),
            },
        ];
        let spans: Vec<_> = spans(&frames, &work, 9)
            .into_iter()
            .map(|span| (span.kind, span.frame, ms(span.end - span.start), span.tid))
            .collect();
        use rho_profiling::GuiSpanKind::*;
        assert_eq!(
            spans,
            [
                (Resolve, 0, 2.0, 9),
                (Paint, 0, 3.0, 9),
                (Latency, 1, 11.0, 9),
                (Resolve, 1, 1.0, 9),
                (Event, 1, 2.0, 9),
                (Poll, 2, 1.0, 9),
            ]
        );
    }

    #[test]
    fn a_report_keeps_the_newest_and_counts_them_all() {
        let t = Instant::now();
        let mut record = Record {
            frames: VecDeque::new(),
            frames_pushed: 0,
            work: VecDeque::new(),
            work_pushed: 0,
            screens: VecDeque::new(),
            ranks: VecDeque::new(),
            ranks_pushed: 0,
            renderer: None,
            keep_all: false,
            tid: None,
        };
        for n in 0..KEPT_FRAMES as u64 + 2 {
            record.push_frame(FrameTiming {
                requested: None,
                start: at(t, n),
                resolved: at(t, n),
                resolve: ResolveTiming::default(),
                end: at(t, n),
                painted: true,
                paint: None,
            });
        }
        assert_eq!(record.frames.len(), KEPT_FRAMES);
        assert_eq!(record.frames_pushed, KEPT_FRAMES as u64 + 2);
        assert_eq!(record.frames.front().unwrap().start, at(t, 2));
        record.keep_all = true;
        record.push_frame(*record.frames.back().unwrap());
        assert_eq!(record.frames.len(), KEPT_FRAMES + 1);
    }

    /// A rank says what woke it as the report's reader looks for it, and
    /// the report keeps the newest while counting them all.
    #[test]
    fn a_rank_says_what_woke_it_and_the_newest_are_kept() {
        let t = Instant::now();
        let rank = |n: u64, woke: Vec<Woke>| Ranked {
            at: at(t, n),
            woke,
            claimed: Duration::from_micros(1500),
            ranked: Duration::from_micros(250),
            heard: Duration::from_micros(100),
        };
        assert_eq!(
            rank_record(
                &rank(7, vec![Woke::System(&["threads", "thread"]), Woke::Rank]),
                t
            ),
            RankRecord {
                at_ms: 7.0,
                woke: vec!["threads/thread".to_owned(), "rank".to_owned()],
                claimed_ms: 1.5,
                ranked_ms: 0.25,
                heard_ms: 0.1,
            }
        );
        let mut record = Record {
            frames: VecDeque::new(),
            frames_pushed: 0,
            work: VecDeque::new(),
            work_pushed: 0,
            screens: VecDeque::new(),
            ranks: VecDeque::new(),
            ranks_pushed: 0,
            renderer: None,
            keep_all: false,
            tid: None,
        };
        for n in 0..KEPT_RANKS as u64 + 1 {
            record.push_rank(rank(n, vec![Woke::Clock]));
        }
        assert_eq!(record.ranks.len(), KEPT_RANKS);
        assert_eq!(record.ranks_pushed, KEPT_RANKS as u64 + 1);
        assert_eq!(record.ranks.front().unwrap().at, at(t, 1));
    }

    /// A screen is recorded when it comes into view, so going back to one
    /// records it again while staying on it does not.
    #[test]
    fn a_screen_is_recorded_when_it_comes_into_view() {
        let t = Instant::now();
        let mut record = Record {
            frames: VecDeque::new(),
            frames_pushed: 0,
            work: VecDeque::new(),
            work_pushed: 0,
            screens: VecDeque::new(),
            ranks: VecDeque::new(),
            ranks_pushed: 0,
            renderer: None,
            keep_all: false,
            tid: None,
        };
        let desk = Address::new("desk", "");
        let thread = Address::new("thread", "7");
        for (n, address) in [
            Some(desk.clone()),
            Some(desk.clone()),
            None,
            Some(thread.clone()),
            Some(desk.clone()),
        ]
        .into_iter()
        .enumerate()
        {
            record.push_screen(at(t, n as u64), address);
        }
        assert_eq!(
            Vec::from(record.screens),
            [
                (at(t, 0), desk.clone()),
                (at(t, 3), thread),
                (at(t, 4), desk)
            ]
        );
    }

    #[test]
    fn a_distribution_reads_its_percentiles_from_the_sorted_values() {
        let values = (1..=100).rev().map(f64::from);
        assert_eq!(
            distribution(values),
            Distribution {
                p50: 51.0,
                p90: 90.0,
                p99: 99.0,
                max: 100.0,
            }
        );
    }

    /// The report as a host stores it: the frames the shell reported and
    /// the rolling profile's newest segments, which decode as Dial9.
    #[test]
    fn a_report_carries_the_frames_and_the_rolling_profile() {
        use blitz_shell::timing::Observer as _;
        let running = start(None).unwrap();
        let t = Instant::now();
        Observer.frame(&FrameTiming {
            requested: Some(t),
            start: at(t, 1),
            resolved: at(t, 3),
            resolve: ResolveTiming::default(),
            end: at(t, 7),
            painted: true,
            paint: None,
        });
        Observer.work(&WorkTiming {
            kind: WorkKind::Poll,
            start: t,
            end: at(t, 1),
        });
        shown(Some(Address::new("thread", "7")));
        ranked(Ranked {
            at: at(t, 2),
            woke: vec![Woke::Clock],
            claimed: Duration::ZERO,
            ranked: Duration::from_millis(1),
            heard: Duration::ZERO,
        });
        chose(&Choice::Gpu(crate::renderer::Adapter {
            name: "Apple M2".into(),
            device_type: dioxus_native::DeviceType::IntegratedGpu,
            backend: "Vulkan".into(),
        }));
        let deadline = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < deadline {
            std::hint::black_box((1..1000).sum::<u64>());
        }
        let report: serde_json::Value = serde_json::from_slice(&snapshot().unwrap()).unwrap();
        running.finish().unwrap();
        assert_eq!(report["schema"], "rho-gui-telemetry");
        assert_eq!(report["version"], 6);
        let frames = report["frames"].as_array().unwrap();
        let frame = frames.last().unwrap();
        assert_eq!(
            (
                &frame["latency_ms"],
                &frame["resolve_ms"],
                &frame["paint_ms"]
            ),
            (
                &serde_json::json!(7.0),
                &serde_json::json!(2.0),
                &serde_json::json!(4.0)
            )
        );
        assert_eq!(
            report["work"].as_array().unwrap().last().unwrap()["kind"],
            "poll"
        );
        assert_eq!(
            report["screens"].as_array().unwrap().last().unwrap()["address"],
            "thread:7"
        );
        assert_eq!(
            report["ranks"].as_array().unwrap().last().unwrap()["woke"],
            serde_json::json!(["clock"])
        );
        assert_eq!(
            report["renderer"],
            serde_json::json!({
                "renderer": "VelloGpu",
                "why": "wgpu found \"Apple M2\" (IntegratedGpu, Vulkan)",
                "adapter": {
                    "name": "Apple M2",
                    "device_type": "IntegratedGpu",
                    "backend": "Vulkan",
                },
            })
        );
        let segments = report["cpu_profile"]["segments"].as_array().unwrap();
        assert!(!segments.is_empty(), "no CPU profile in the report");
        for segment in segments {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(segment.as_str().unwrap())
                .unwrap();
            let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
                let mut raw = Vec::new();
                std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&bytes[..]), &mut raw)
                    .unwrap();
                raw
            } else {
                bytes
            };
            assert!(dial9_trace_format::decoder::Decoder::new(&bytes).is_some());
        }
    }
}
