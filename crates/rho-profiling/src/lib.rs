//! Dial9 CPU profiling shared by Rho executables.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use dial9_core::buffer::DiskBuffer;
use dial9_core::clock::clock_monotonic_ns;
use dial9_core::recorder::recorder;
use dial9_core::recording::Recorder;
use dial9_core::worker::processors::{GzipCompressor, WriteBackProcessor};
use dial9_perf_self_profile::{CpuProfilingConfig, RecorderPerfExt as _};
use dial9_trace_format::TraceEvent;

const DEFAULT_FREQUENCY_HZ: u64 = 100;

/// Where a trace's addresses become names.
enum Symbols {
    /// Dial9's own worker resolves them before each segment is written, so
    /// the trace file reads on its own.
    InProcess,
    /// Segments keep raw addresses for a reader with the binary's symbols.
    Offline,
}

pub struct CpuProfiler {
    path: PathBuf,
    output_path: PathBuf,
    start_instant: Instant,
    start_monotonic_ns: u64,
    recorder: Recorder,
}

/// What the GUI was doing over a span of time, placed on the same
/// monotonic timeline as the CPU samples.
pub struct GuiSpan {
    pub kind: GuiSpanKind,
    pub start: Instant,
    pub end: Instant,
    /// The thread the work ran on, so it lands on that thread's samples.
    pub tid: u64,
    /// Which frame it belongs to, counted from the start; the event or
    /// poll that asked for a frame carries that frame's number.
    pub frame: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiSpanKind {
    /// From what asked for a frame to the frame's end.
    Latency = 0,
    /// Resolving the document: styles and layout.
    Resolve = 1,
    /// Painting the resolved document.
    Paint = 2,
    /// Handling one window event.
    Event = 3,
    /// Polling the document.
    Poll = 4,
    /// Of a paint, recording the scene.
    Record = 5,
    /// Of a paint, drawing the frame's pixels where it changed.
    Raster = 6,
    /// Of a paint, waiting for a buffer to show the frame in.
    Buffer = 7,
    /// Of a paint, bringing that buffer up to date.
    Copy = 8,
    /// Of a paint, handing the buffer to the compositor.
    Present = 9,
}

#[derive(TraceEvent)]
struct RhoProfileSession {
    #[traceevent(timestamp)]
    timestamp_ns: u64,
    frequency_hz: u64,
}

#[derive(TraceEvent)]
struct RhoGuiSpanV1 {
    #[traceevent(timestamp)]
    timestamp_ns: u64,
    duration_ns: u64,
    tid: u64,
    /// A [`GuiSpanKind`].
    kind: u64,
    frame: u64,
}

/// The newest rolling segments a running profiler has on disk, oldest first.
pub struct RollingSegments {
    pub segments: Vec<Vec<u8>>,
    /// Whether the last segment is the one the writer had not sealed yet, so
    /// a reader can say how much of its tail is a real hole and how much is
    /// simply the newest thing recorded.
    pub tail_unsealed: bool,
}

/// Reads the segment the writer is still appending to, up to whatever the
/// flush thread has put on disk. `None` when there is nothing usable there:
/// a just-rotated file has no header yet, and an unreadable one is no worse
/// than the sealed-only snapshot we used to take.
fn read_unsealed_segment(path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    dial9_trace_format::decoder::Decoder::new(&bytes)?;
    (!bytes.is_empty()).then_some(bytes)
}

impl CpuProfiler {
    pub fn start(path: impl Into<PathBuf>) -> anyhow::Result<Self> {
        Self::start_at(path, DEFAULT_FREQUENCY_HZ)
    }

    /// [`start`](Self::start) sampling `frequency_hz` times a second: a
    /// window's frames are milliseconds, so a GUI samples oftener than a
    /// host whose work is seconds.
    pub fn start_at(path: impl Into<PathBuf>, frequency_hz: u64) -> anyhow::Result<Self> {
        let path = absolute_path(path.into())?;
        let output_path = dial9_output_path(&path);
        remove_if_exists(&output_path)?;
        remove_if_exists(&dial9_raw_output_path(&path))?;
        let writer = DiskBuffer::single_file(&path)
            .with_context(|| format!("create Dial9 trace {}", path.display()))?;
        Self::start_with_writer(path, output_path, writer, frequency_hz, Symbols::InProcess)
    }

    /// Starts a bounded profiler whose self-contained segments rotate by time,
    /// as `trace.N.bin` files in `directory`.
    ///
    /// Its segments keep raw addresses: this is the always-on profiler of a
    /// GUI that may run on a phone, and in-process symbolization is a thread
    /// that can cost more than the program it watches. A reader symbolizes
    /// offline from the snapshot's `/proc/self/maps` and the build's debug
    /// file.
    pub fn start_rolling(
        directory: impl Into<PathBuf>,
        rotation_period: Duration,
        max_total_size: u64,
        frequency_hz: u64,
    ) -> anyhow::Result<Self> {
        let directory = absolute_path(directory.into())?;
        let writer = DiskBuffer::builder()
            .base_path(&directory)
            .max_file_size(max_total_size)
            .max_total_size(max_total_size)
            .rotation_period(rotation_period)
            .build()
            .with_context(|| format!("create rolling Dial9 trace in {}", directory.display()))?;
        let path = writer
            .trace_dir()
            .join(format!("{}.bin", writer.trace_stem()));
        let output_path = dial9_output_path(&path);
        Self::start_with_writer(path, output_path, writer, frequency_hz, Symbols::Offline)
    }

    fn start_with_writer(
        path: PathBuf,
        output_path: PathBuf,
        writer: DiskBuffer,
        frequency_hz: u64,
        symbols: Symbols,
    ) -> anyhow::Result<Self> {
        let recorder = recorder(writer)
            .with_cpu_profiling(CpuProfilingConfig::default().frequency_hz(frequency_hz));
        let recorder = match symbols {
            // Dial9's default pipeline: symbolize, gzip, write back.
            Symbols::InProcess => recorder,
            Symbols::Offline => recorder.processors(vec![
                Box::new(GzipCompressor),
                Box::new(WriteBackProcessor::default()),
            ]),
        };
        let recorder = recorder.build();
        // Dial9 allows one recorder per process and hands any later one back
        // disabled rather than failing.
        anyhow::ensure!(
            recorder.handle().is_enabled(),
            "start Dial9 profiler: this process already has one"
        );
        let start_instant = Instant::now();
        let start_monotonic_ns = clock_monotonic_ns();
        recorder.handle().record_event(RhoProfileSession {
            timestamp_ns: start_monotonic_ns,
            frequency_hz,
        });
        Ok(Self {
            path,
            output_path,
            start_instant,
            start_monotonic_ns,
            recorder,
        })
    }

    /// Copies the newest rolling segments, oldest first, including the one
    /// still being written.
    ///
    /// The unsealed tail is where the stalls we chase end up: a segment is
    /// sealed by write activity, so a freeze that stops the world leaves its
    /// own samples in the active file, and taking only sealed segments loses
    /// exactly the seconds worth having. Truncation costs nothing, since the
    /// decoder stops at the last whole frame.
    pub fn snapshot_segments(&self, limit: usize) -> anyhow::Result<RollingSegments> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        let mut segments = BTreeMap::<u32, (Option<PathBuf>, Option<PathBuf>)>::new();
        let mut active: Option<(u32, PathBuf)> = None;
        for entry in std::fs::read_dir(parent)? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(rest) = name
                .strip_prefix(stem.as_ref())
                .and_then(|name| name.strip_prefix('.'))
            else {
                continue;
            };
            let Some((index, suffix)) = rest.split_once(".bin") else {
                continue;
            };
            if !suffix.is_empty() && suffix != ".gz" && suffix != ".active" {
                continue;
            }
            let Ok(index) = index.parse::<u32>() else {
                continue;
            };
            if suffix == ".active" {
                // Newest wins: a rotation between two read_dir entries can
                // leave a stale active file behind.
                if active.as_ref().is_none_or(|(at, _)| *at < index) {
                    active = Some((index, path));
                }
                continue;
            }
            let paths = segments.entry(index).or_default();
            if suffix == ".gz" {
                paths.1 = Some(path);
            } else {
                paths.0 = Some(path);
            }
        }
        let tail = active.and_then(|(_, path)| read_unsealed_segment(&path));
        let sealed_limit = limit.saturating_sub(usize::from(tail.is_some()));
        let skip = segments.len().saturating_sub(sealed_limit);
        let mut segments = segments
            .into_values()
            .skip(skip)
            .filter_map(|(raw, compressed)| {
                for path in compressed.into_iter().chain(raw) {
                    match std::fs::read(&path) {
                        Ok(bytes) => return Some(Ok(bytes)),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(error) => {
                            return Some(Err(error).with_context(|| {
                                format!("read Dial9 segment {}", path.display())
                            }));
                        }
                    }
                }
                // The background processor may replace or evict a segment
                // between read_dir and read. A missing segment is harmless.
                None
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        let tail_unsealed = tail.is_some();
        segments.extend(tail);
        Ok(RollingSegments {
            segments,
            tail_unsealed,
        })
    }

    /// Stops a rolling profiler and flushes its current segment.
    pub fn shutdown(self) -> anyhow::Result<()> {
        self.recorder.graceful_shutdown(Duration::from_secs(30));
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn finish(self) -> anyhow::Result<PathBuf> {
        self.finish_with_gui_spans([])
    }

    pub fn finish_with_gui_spans(
        self,
        spans: impl IntoIterator<Item = GuiSpan>,
    ) -> anyhow::Result<PathBuf> {
        for span in spans {
            self.recorder.handle().record_event(RhoGuiSpanV1 {
                timestamp_ns: instant_ns(span.start, self.start_instant, self.start_monotonic_ns),
                duration_ns: duration_ns(span.end.saturating_duration_since(span.start)),
                tid: span.tid,
                kind: span.kind as u64,
                frame: span.frame,
            });
        }
        self.recorder.graceful_shutdown(Duration::from_secs(30));
        let raw_output = dial9_raw_output_path(&self.path);
        if raw_output.exists() {
            return Ok(raw_output);
        }
        if self.output_path.exists() {
            validate_compressed_trace(&self.output_path)?;
            return Ok(self.output_path);
        }
        anyhow::bail!(
            "Dial9 did not produce trace output at {} or {}",
            self.output_path.display(),
            raw_output.display()
        )
    }
}

fn instant_ns(instant: Instant, anchor: Instant, anchor_ns: u64) -> u64 {
    if let Some(elapsed) = instant.checked_duration_since(anchor) {
        anchor_ns.saturating_add(duration_ns(elapsed))
    } else {
        anchor_ns.saturating_sub(duration_ns(anchor.duration_since(instant)))
    }
}

fn duration_ns(duration: Duration) -> u64 {
    duration.as_nanos().min(u128::from(u64::MAX)) as u64
}

/// Return the calling thread's operating-system thread id.
pub fn current_tid() -> u64 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // SAFETY: gettid has no arguments or memory-safety preconditions.
        unsafe { libc::syscall(libc::SYS_gettid) as u64 }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        // SAFETY: pthread_self has no arguments or memory-safety preconditions.
        unsafe { libc::pthread_self() as u64 }
    }
}

/// Returns Dial9's monotonic timestamp so external timing rings can align to
/// it.
pub fn monotonic_ns() -> u64 {
    clock_monotonic_ns()
}

pub fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

fn dial9_output_path(path: &Path) -> PathBuf {
    dial9_segment_path(path, ".bin.gz")
}

fn dial9_raw_output_path(path: &Path) -> PathBuf {
    dial9_segment_path(path, ".bin")
}

fn dial9_segment_path(path: &Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    path.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{stem}.0{suffix}"))
}

fn validate_compressed_trace(path: &Path) -> anyhow::Result<()> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("open compressed Dial9 trace {}", path.display()))?;
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(file)
        .read_to_end(&mut bytes)
        .with_context(|| format!("validate compressed Dial9 trace {}", path.display()))?;
    let mut decoder = dial9_trace_format::decoder::Decoder::new(&bytes)
        .with_context(|| format!("invalid Dial9 trace header in {}", path.display()))?;
    while decoder
        .next_frame()
        .with_context(|| format!("decode Dial9 trace {}", path.display()))?
        .is_some()
    {}
    Ok(())
}

fn remove_if_exists(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(error).with_context(|| format!("remove old Dial9 trace {}", path.display()))
        }
    }
}

fn absolute_path(path: PathBuf) -> anyhow::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(std::env::current_dir()
            .context("read current directory for CPU profile")?
            .join(path))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    /// Dial9 runs one recorder per process, so the tests that start one take
    /// turns.
    static RECORDER: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn writes_a_dial9_profile() {
        let _recorder = RECORDER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cpu.bin");
        std::fs::write(directory.path().join("cpu.0.bin.gz"), b"stale").unwrap();
        let profiler = super::CpuProfiler::start(&path).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
        while std::time::Instant::now() < deadline {
            std::hint::black_box((1..100).sum::<u64>());
        }
        let span_start = std::time::Instant::now();
        let output = profiler
            .finish_with_gui_spans([super::GuiSpan {
                kind: super::GuiSpanKind::Paint,
                start: span_start,
                end: span_start + std::time::Duration::from_millis(1),
                tid: super::current_tid(),
                frame: 7,
            }])
            .unwrap();
        assert_eq!(output, directory.path().join("cpu.0.bin.gz"));
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(std::fs::File::open(&output).unwrap())
            .read_to_end(&mut bytes)
            .unwrap();
        let mut spans = Vec::new();
        dial9_trace_format::decoder::Decoder::new(&bytes)
            .unwrap()
            .for_each_event(|event| {
                if event.name == "RhoGuiSpanV1" {
                    let fields: std::collections::HashMap<_, _> = event
                        .field_names()
                        .zip(event.fields.iter().cloned())
                        .collect();
                    spans.push(format!(
                        "{:?} {:?} {:?}",
                        fields["kind"], fields["frame"], fields["duration_ns"]
                    ));
                }
            })
            .unwrap();
        assert_eq!(spans, ["Varint(2) Varint(7) Varint(1000000)"]);
    }

    /// A freeze is recorded in the segment still being written, because the
    /// writes that would seal it are what the freeze stopped. Sealed-only
    /// snapshots dropped exactly that, so the tail comes back marked.
    #[test]
    fn a_rolling_snapshot_keeps_the_unsealed_tail() {
        let _recorder = RECORDER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let directory = tempfile::tempdir().unwrap();
        let profiler = super::CpuProfiler::start_rolling(
            directory.path(),
            std::time::Duration::from_millis(100),
            1024 * 1024,
            100,
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while std::time::Instant::now() < deadline {
            std::hint::black_box((1..1000).sum::<u64>());
        }
        let snapshot = profiler.snapshot_segments(8).unwrap();
        assert!(snapshot.tail_unsealed, "the active segment was dropped");
        let tail = snapshot.segments.last().expect("a tail to read");
        assert!(
            dial9_trace_format::decoder::Decoder::new(tail).is_some(),
            "the unsealed tail does not decode"
        );
        profiler.shutdown().unwrap();
    }
}
