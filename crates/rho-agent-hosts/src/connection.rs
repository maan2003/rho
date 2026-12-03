//! Agent host connection: an IO task on the tokio runtime the caller hands in,
//! bridged to the reader through sinks. Each thing the host pushes has a
//! stream of its own, and what they carry becomes [`ConnEvent`]s on a
//! futures channel the workspace awaits (no polling); every request is a
//! stream of its own, answered once.

use std::future::Future;
use std::sync::{Arc, Mutex};

use anyhow::Context as _;

use crate::protocol;

/// Set when the client is going away, before its tokio runtime is dropped.
///
/// A supervisor waiting out a reconnect delay is a task inside
/// `tokio::time::sleep`, and a sleep still being polled when its runtime
/// shuts down panics in tokio's timer ("A Tokio 1.x context was found, but
/// it is being shutdown"). The supervisor has to end before the runtime
/// does, so quit says so here and every supervisor wakes and stops.
static CLOSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CLOSED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Ends every host supervisor. Called from the app's quit hook, which runs
/// while the runtime is still there; nothing waits for the supervisors,
/// they are told and quit carries on.
pub fn close() {
    CLOSING.store(true, std::sync::atomic::Ordering::SeqCst);
    CLOSED.notify_waiters();
}

fn closing() -> bool {
    CLOSING.load(std::sync::atomic::Ordering::SeqCst)
}

/// Puts the flag back, for a test that has just closed the world. Nothing
/// reopens a real client: it is quitting.
#[cfg(test)]
fn reopen() {
    CLOSING.store(false, std::sync::atomic::Ordering::SeqCst);
}

const INITIAL_RECONNECT_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
const MAX_RECONNECT_DELAY: std::time::Duration = std::time::Duration::from_secs(10);
/// How often a host on another wire is dialled again, to find it updated.
const WIRE_REDIAL_DELAY: std::time::Duration = std::time::Duration::from_secs(5 * 60);

fn next_reconnect_delay(delay: std::time::Duration) -> std::time::Duration {
    (delay * 2).min(MAX_RECONNECT_DELAY)
}

use crate::{AttachTarget, Dialer, HostId, HostStream, IrohAccess};

/// A connection event tagged with the agent host it came from. Every attached
/// host feeds the same channel, so the workspace handles one ordered stream
/// rather than polling several.
pub struct HostEvent {
    pub host: HostId,
    pub event: ConnEvent,
}

/// One host's end of the shared event channel. Every IO task holds a clone
/// and stamps its own [`HostId`] on whatever it sends.
#[derive(Clone)]
pub(crate) struct EventSink {
    host: HostId,
    events: std::sync::Arc<dyn crate::HostSink>,
}

impl EventSink {
    /// Hands one event to whoever is listening; the only way it fails is
    /// that nobody is, which means the same thing whatever the event was.
    pub(crate) fn unbounded_send(&self, event: ConnEvent) -> Result<(), crate::SinkClosed> {
        self.events.send(HostEvent {
            host: self.host,
            event,
        })
    }
}

pub enum ConnEvent {
    /// The host is up.
    Ready,
    /// Several events in order, delivered as one. An agent host sends them
    /// separately; a test that stands for one stands for the batch.
    Many(Vec<ConnEvent>),
    ServerError(String),
    /// Connected, and the host has said nothing for a while: it may still
    /// answer.
    Recovering,
    Recovered,
    /// A dial failed or the connection dropped, for this reason; the
    /// window dials again by itself. Said once until the host answers.
    Disconnected(String),
    /// The host will not take this device, for this reason, said from the
    /// host's side: `speaks rho/ui/72`, `refused this device over ssh: …`.
    /// A host on another wire is dialled again every few minutes, as an
    /// update on either side mends it; for any other reason nothing dials
    /// again until the user asks ([`Connection::retry_now`]). Said until a
    /// dial gets through.
    Refused(String),
    /// The host does not trust this device yet: `command`, run on the host,
    /// enrolls it, and the window tries again within half a minute.
    Unenrolled {
        command: String,
    },
}

/// How to dial another stream to the agent host: another bi-stream on the
/// already authenticated iroh connection. Set by the IO task once
/// connected.
pub(crate) type ChannelDialer = rho_rpc::Dialer;

/// One call of the machine on a stream of its own. A refusal is an error.
async fn dial_call<C: rho_rpc::protocol::Call>(
    dialer: ChannelDialer,
    call: C,
) -> anyhow::Result<C::Reply> {
    let mut stream = dialer.open(C::PRIORITY).await?;
    rho_rpc::protocol::call(&mut stream, call).await
}

async fn dial_gui_telemetry(dialer: ChannelDialer, snapshot: Vec<u8>) -> anyhow::Result<String> {
    anyhow::ensure!(
        snapshot.len() <= crate::protocol::MAX_GUI_TELEMETRY_BYTES,
        "GUI telemetry snapshot is too large"
    );
    dial_call(dialer, protocol::GuiTelemetryUpload { snapshot }).await
}

pub struct Connection {
    link: Link,
    /// Cuts the wait before the next dial short.
    retry: Arc<tokio::sync::Notify>,
    /// Dropping this aborts the IO task, tearing the connection down with the
    /// workspace. A host in this process has none.
    _io_task: Option<AbortOnDrop<()>>,
}

/// Where a host's work runs and how it reaches the host: the way a client
/// crate opens streams of its own on the host's connection. Clonable, and
/// valid across reconnects: each use dials whatever connection is up.
#[derive(Clone)]
pub struct Link {
    runtime: Option<tokio::runtime::Handle>,
    /// `None` until the IO task connects; streams cannot open earlier.
    dialer: Arc<Mutex<Option<ChannelDialer>>>,
}

impl Link {
    /// A link to no host, for work whose host has gone: every use reports
    /// the same "not connected" as a dropped connection.
    pub fn detached() -> Self {
        Self {
            runtime: None,
            dialer: Arc::default(),
        }
    }

    /// Puts the host in this process: every stream opened from now on is
    /// handed over here, far end first, for a test to answer as the host
    /// would. For a link nothing dials: a detached one, or one from
    /// [`in_process`]; a supervisor's next connection would take the host
    /// back.
    pub fn connect_in_process(&self) -> crate::InProcessHost {
        let (streams, opened) = tokio::sync::mpsc::unbounded_channel();
        *self.dialer.lock().unwrap() = Some(ChannelDialer::InProcess(streams));
        opened
    }

    /// Stores a GUI performance snapshot on the host, which answers where
    /// it put it.
    pub fn upload_gui_telemetry(
        &self,
        snapshot: Vec<u8>,
    ) -> impl Future<Output = anyhow::Result<String>> + Send + 'static {
        self.run(|dialer| dial_gui_telemetry(dialer, snapshot))
    }

    /// Makes one call of the machine on a stream of its own. The answer
    /// needs no particular executor; a refusal is an error.
    pub fn call<C: rho_rpc::protocol::Call>(
        &self,
        call: C,
    ) -> impl Future<Output = anyhow::Result<C::Reply>> + Send + 'static + use<C> {
        self.run(|dialer| dial_call(dialer, call))
    }

    /// Runs `work` against the host on the connection's runtime. The answer
    /// needs no particular executor; dropping it cancels the work. An
    /// in-process host's work runs in the answer itself, on whatever
    /// executor polls it: nothing in it needs a runtime, and a test steps
    /// it with everything else.
    pub fn run<T, F, W>(
        &self,
        work: W,
    ) -> impl Future<Output = anyhow::Result<T>> + Send + 'static + use<T, F, W>
    where
        W: FnOnce(Dialer) -> F,
        F: Future<Output = anyhow::Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        let dialer = self.dialer.lock().unwrap().clone();
        if let Some(dialer @ ChannelDialer::InProcess(_)) = dialer {
            return futures::future::Either::Left(work(dialer));
        }
        let task = match (&self.runtime, dialer) {
            (Some(runtime), Some(dialer)) => Some(AbortOnDrop(runtime.spawn(work(dialer)))),
            _ => None,
        };
        futures::future::Either::Right(async move {
            let Some(mut task) = task else {
                anyhow::bail!("not connected to an agent host");
            };
            (&mut task.0)
                .await
                .map_err(|error| anyhow::anyhow!("connection task failed: {error}"))?
        })
    }
}

/// A task that ends when its owner lets go of it.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Connection {
    /// The way a client crate reaches this host.
    pub fn link(&self) -> Link {
        self.link.clone()
    }

    /// Dials again now: rather than after the wait since the last try, or
    /// after a refusal, which waits for this; a connection that is up but
    /// has gone quiet is closed and dialled afresh. A dial under way goes
    /// on as it was.
    pub fn retry_now(&self) {
        self.retry.notify_waiters();
    }
}

/// Attaches one agent host. Its events join `events`, tagged with `host`, so
/// several agent hosts feed the workspace through a single ordered stream.
/// `streams` is handed the host's [`Link`] and returns the streams that
/// open on every connection. The connection's work runs on `runtime`.
pub fn spawn(
    host: HostId,
    target: AttachTarget,
    events: Arc<dyn crate::HostSink>,
    streams: impl FnOnce(Link) -> Vec<Arc<dyn HostStream>>,
    runtime: &tokio::runtime::Handle,
) -> Connection {
    let events = EventSink { host, events };
    let link = Link {
        runtime: Some(runtime.clone()),
        dialer: Arc::default(),
    };
    let streams = streams(link.clone());
    let dialer = link.dialer.clone();
    let retry = Arc::new(tokio::sync::Notify::new());
    let io_task = runtime.spawn(supervise(target, events, streams, dialer, retry.clone()));
    Connection {
        link,
        retry,
        _io_task: Some(AbortOnDrop(io_task)),
    }
}

/// A host in this process, for a test: nothing dials, and every stream
/// opened to the host is handed to the receiver, far end first, for the
/// test to answer as the host would. `streams` is called as [`spawn`]
/// calls it, but they never run: nothing connects.
pub fn in_process(
    streams: impl FnOnce(Link) -> Vec<Arc<dyn HostStream>>,
) -> (Connection, crate::InProcessHost) {
    let link = Link::detached();
    let opened = link.connect_in_process();
    drop(streams(link.clone()));
    let connection = Connection {
        link,
        retry: Arc::new(tokio::sync::Notify::new()),
        _io_task: None,
    };
    (connection, opened)
}

async fn supervise(
    target: AttachTarget,
    events: EventSink,
    streams: Vec<Arc<dyn HostStream>>,
    dialer: Arc<Mutex<Option<ChannelDialer>>>,
    retry: Arc<tokio::sync::Notify>,
) {
    let mut delay = INITIAL_RECONNECT_DELAY;
    // What the window has heard since the host last answered: a host
    // dialled again and again says it once, so the reason it went stays
    // what the window shows.
    let mut said = Said::Nothing;
    loop {
        if closing() {
            break;
        }
        let mut connected = false;
        let result = run(
            target.clone(),
            &events,
            &streams,
            &dialer,
            &retry,
            &mut connected,
        )
        .await;
        *dialer.lock().unwrap() = None;
        if events.events.is_closed() {
            break;
        }
        if connected {
            delay = INITIAL_RECONNECT_DELAY;
        }
        let error = match result {
            Ok(()) => anyhow::anyhow!("the connection closed"),
            Err(error) => error,
        };
        // Enrollment already reported its code and waited for approval;
        // a redial the user asked for goes at once. Neither adds backoff.
        if error.is::<EnrollmentPending>() || error.is::<Redial>() {
            said = Said::Nothing;
            delay = INITIAL_RECONNECT_DELAY;
            continue;
        }
        // The user hears what happened in their words; how the transport
        // failed is the log's.
        tracing::warn!(host = %target.describe(), detail = %format!("{error:#}"), "agent host connection ended");
        let refused = refusal(&error);
        if let Some(event) = said.hear(refused.as_ref(), Ended::of(&error, connected))
            && events.unbounded_send(event).is_err()
        {
            break;
        }
        // The waiters are made before the flag is read: a `close` or a
        // retry between the two would otherwise reach nobody.
        let closed = CLOSED.notified();
        let retried = retry.notified();
        if closing() {
            break;
        }
        let wait = match refused.as_ref().map(Refusal::redial) {
            Some(None) => futures::future::Either::Left(futures::future::pending()),
            Some(Some(redial)) => futures::future::Either::Right(tokio::time::sleep(redial)),
            None => futures::future::Either::Right(tokio::time::sleep(delay)),
        };
        tokio::select! {
            _ = wait => {}
            _ = retried => {
                delay = INITIAL_RECONNECT_DELAY;
                continue;
            }
            _ = closed => break,
        }
        delay = next_reconnect_delay(delay);
    }
}

/// What the window has heard of a host since it last answered.
#[derive(Debug, PartialEq, Eq)]
enum Said {
    Nothing,
    Away,
    Refused(Refusal),
}

impl Said {
    /// What the window hears of a dial that ended, refused or not, and how;
    /// nothing when that is what it heard.
    fn hear(&mut self, refused: Option<&Refusal>, ended: Ended) -> Option<ConnEvent> {
        if ended != Ended::Unreached {
            *self = Self::Nothing;
        }
        match refused {
            Some(refused) => {
                *self = Self::Refused(refused.clone());
                Some(ConnEvent::Refused(refused.reason().to_owned()))
            }
            // A host on another wire is restarted to update it: until a dial
            // gets through, it still needs the update it needed.
            None if matches!(self, Self::Away | Self::Refused(Refusal::Wire(_))) => None,
            None => {
                *self = Self::Away;
                let reason = match ended {
                    Ended::Unreached => "cannot reach the host",
                    Ended::Lost => "connection lost",
                    Ended::Silent => "not answering",
                };
                Some(ConnEvent::Disconnected(reason.to_owned()))
            }
        }
    }
}

/// How a dial ended, as far as the window tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    /// The host never answered on it.
    Unreached,
    /// The host answered, and then the connection ended.
    Lost,
    /// The host answered, then said nothing until the connection was given
    /// up on: by this side ([`GIVE_UP_AFTER`]), or by the transport.
    Silent,
}

impl Ended {
    fn of(error: &anyhow::Error, connected: bool) -> Self {
        let timed_out = error.is::<Silent>()
            || error.chain().any(|cause| {
                matches!(
                    cause.downcast_ref::<iroh::endpoint::ConnectionError>(),
                    Some(iroh::endpoint::ConnectionError::TimedOut)
                )
            });
        match (connected, timed_out) {
            (false, _) => Self::Unreached,
            (true, false) => Self::Lost,
            (true, true) => Self::Silent,
        }
    }
}

/// Why the host will not take this device, in the host's words, as what
/// follows its name (`lab speaks rho/ui/72`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Refusal {
    /// It speaks another wire: an update on either side mends it.
    Wire(String),
    /// Only the user can mend it.
    User(String),
}

impl Refusal {
    fn reason(&self) -> &str {
        match self {
            Self::Wire(reason) | Self::User(reason) => reason,
        }
    }

    /// How long until the host is dialled again by itself: an update on
    /// either side mends a host on another wire, so now and then; any
    /// other refusal is the user's to mend, and the next dial is theirs.
    fn redial(&self) -> Option<std::time::Duration> {
        match self {
            Self::Wire(_) => Some(WIRE_REDIAL_DELAY),
            Self::User(_) => None,
        }
    }
}

/// Why the host will not take this device, when that is why `error` ended
/// the dial.
fn refusal(error: &anyhow::Error) -> Option<Refusal> {
    if let Some(mismatch) = error.downcast_ref::<rho_rpc::WireMismatch>() {
        return Some(Refusal::Wire(format!(
            "speaks {} · this window speaks {}",
            mismatch.host, mismatch.ours
        )));
    }
    error
        .downcast_ref::<NeedsYou>()
        .map(|needs| Refusal::User(needs.0.clone()))
}

/// The host refused this device, for a reason only the user can mend.
#[derive(Debug)]
struct NeedsYou(String);

impl std::fmt::Display for NeedsYou {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NeedsYou {}

/// The user asked for a dial while the connection was up.
#[derive(Debug)]
struct Redial;

impl std::fmt::Display for Redial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dialled again at the user's word")
    }
}

impl std::error::Error for Redial {}

async fn abort_tasks<T: 'static>(tasks: &mut tokio::task::JoinSet<T>) {
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

async fn run(
    target: AttachTarget,
    events: &EventSink,
    streams: &[Arc<dyn HostStream>],
    dialer: &Mutex<Option<ChannelDialer>>,
    retry: &tokio::sync::Notify,
    connected: &mut bool,
) -> anyhow::Result<()> {
    // Held for the whole connection: the endpoint is what the iroh
    // connection runs on.
    let (connection, _endpoint, process) = match target {
        AttachTarget::Local { runtime_dir } => {
            let (connection, endpoint, process) = connect_local(&runtime_dir).await?;
            (connection, endpoint, Some(process))
        }
        AttachTarget::Iroh {
            endpoint_id,
            pq_id,
            access,
        } => {
            let (connection, endpoint) = connect_iroh(endpoint_id, pq_id, &access, events).await?;
            (connection, endpoint, None)
        }
    };
    let media = rho_rpc::media::Mux::new(connection.clone());
    let uni = media.clone();
    tokio::spawn(async move { uni.receive_uni().await });
    let bi = media.clone();
    tokio::spawn(async move { bi.receive_bi().await });
    *dialer.lock().unwrap() = Some(ChannelDialer::Iroh {
        connection: connection.clone(),
        media,
    });
    if events.unbounded_send(ConnEvent::Ready).is_err() {
        return Ok(());
    }
    *connected = true;

    let streams_dialer = dialer
        .lock()
        .unwrap()
        .clone()
        .context("connected without a dialer")?;

    // The connection lasts until it closes, its host goes silent or its
    // process goes, or the user dials again; a stream that ends meanwhile
    // opens again alone.
    let mut stream_tasks = tokio::task::JoinSet::new();
    let ended = tokio::select! {
        never = keep_streams(streams, streams_dialer, &mut stream_tasks) => match never {},
        reason = connection.closed() => anyhow::Error::new(reason).context("the connection closed"),
        () = hear(&connection, events) => {
            connection.close(0u32.into(), b"not answering");
            Silent.into()
        }
        gone = exited(process) => {
            connection.close(0u32.into(), b"the agent host process exited");
            gone
        }
        _ = retry.notified() => {
            connection.close(0u32.into(), b"dialled again");
            Redial.into()
        }
    };
    abort_tasks(&mut stream_tasks).await;
    Err(ended)
}

/// Watches what the host sends for as long as the connection is up: says
/// when it goes quiet and when it speaks again, and ends once it has said
/// nothing for [`GIVE_UP_AFTER`].
async fn hear(connection: &iroh::endpoint::Connection, events: &EventSink) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
    let mut quiet = Quiet::new(
        connection.stats().authenticated_packets,
        tokio::time::Instant::now(),
    );
    loop {
        interval.tick().await;
        let now = tokio::time::Instant::now();
        if let Some(event) = quiet.observe(connection.stats().authenticated_packets, now)
            && events.unbounded_send(event).is_err()
        {
            // Nobody listens: the connection ends some other way.
            return futures::future::pending().await;
        }
        if quiet.given_up(now) {
            return;
        }
    }
}

/// The host said nothing for [`GIVE_UP_AFTER`], and the connection was
/// given up.
#[derive(Debug)]
struct Silent;

impl std::fmt::Display for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the host said nothing for ten seconds")
    }
}

impl std::error::Error for Silent {}

/// How long a connected host may say nothing before the window shows it
/// as not answering. Iroh's heartbeat reaches us from a live host at least
/// every five seconds, so this is one missed.
const QUIET_NOTICE_AFTER: std::time::Duration = std::time::Duration::from_secs(7);
/// How long a connected host may say nothing before its connection is
/// given up and the host dialled again: two heartbeats missed.
const GIVE_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(10);
// The transport's own limit is only a backstop: it counts from what this
// side last sent after hearing, so it may run a heartbeat longer.
const _: () =
    assert!(GIVE_UP_AFTER.as_secs() < rho_iroh_auth::AUTHENTICATED_IDLE_TIMEOUT.as_secs());

/// Whether a connected host has gone quiet, from how many packets it has
/// sent so far. It says only when that changes.
struct Quiet {
    heard: u64,
    heard_at: tokio::time::Instant,
    quiet: bool,
}

impl Quiet {
    fn new(heard: u64, now: tokio::time::Instant) -> Self {
        Self {
            heard,
            heard_at: now,
            quiet: false,
        }
    }

    /// `heard` packets so far, at `now`: `Recovering` when the host has
    /// just gone quiet, `Recovered` when a quiet host speaks again.
    fn observe(&mut self, heard: u64, now: tokio::time::Instant) -> Option<ConnEvent> {
        if heard != self.heard {
            self.heard = heard;
            self.heard_at = now;
        }
        let quiet = now.duration_since(self.heard_at) >= QUIET_NOTICE_AFTER;
        if quiet == self.quiet {
            return None;
        }
        self.quiet = quiet;
        Some(match quiet {
            true => ConnEvent::Recovering,
            false => ConnEvent::Recovered,
        })
    }

    /// Whether the host has said nothing for [`GIVE_UP_AFTER`] at `now`.
    fn given_up(&self, now: tokio::time::Instant) -> bool {
        now.duration_since(self.heard_at) >= GIVE_UP_AFTER
    }
}

/// Runs every stream on the connection for as long as it is up: one that
/// ends, however it ends, is opened again by itself after a wait that
/// grows while it keeps ending soon after opening, so a fault in one,
/// such as the ledger's sync, never takes the others down with it. The
/// streams run in `running`, which the caller ends.
async fn keep_streams(
    streams: &[Arc<dyn HostStream>],
    dialer: ChannelDialer,
    running: &mut tokio::task::JoinSet<(anyhow::Result<()>, std::time::Duration)>,
) -> std::convert::Infallible {
    struct Kept {
        stream: Arc<dyn HostStream>,
        /// How long to wait before opening it again if it ends now.
        delay: std::time::Duration,
    }
    let mut kept: Vec<Kept> = streams
        .iter()
        .map(|stream| Kept {
            stream: stream.clone(),
            delay: INITIAL_RECONNECT_DELAY,
        })
        .collect();
    let mut which = std::collections::HashMap::new();
    let open = |running: &mut tokio::task::JoinSet<_>,
                which: &mut std::collections::HashMap<tokio::task::Id, usize>,
                index: usize,
                stream: &Arc<dyn HostStream>,
                after: std::time::Duration| {
        let run = stream.run(dialer.clone());
        let task = running.spawn(async move {
            tokio::time::sleep(after).await;
            let opened = tokio::time::Instant::now();
            (run.await, opened.elapsed())
        });
        which.insert(task.id(), index);
    };
    for (index, entry) in kept.iter().enumerate() {
        open(
            running,
            &mut which,
            index,
            &entry.stream,
            std::time::Duration::ZERO,
        );
    }
    loop {
        let Some(ended) = running.join_next_with_id().await else {
            // No streams: nothing ends, and the connection is all there is.
            futures::future::pending::<()>().await;
            continue;
        };
        let id = match &ended {
            Ok((id, _)) => *id,
            Err(error) => error.id(),
        };
        let Some(index) = which.remove(&id) else {
            continue;
        };
        let entry = &mut kept[index];
        let name = entry.stream.name();
        let lasted = match ended {
            Ok((_, (Ok(()), lasted))) => {
                tracing::warn!(stream = name, "agent host stream closed");
                lasted
            }
            Ok((_, (Err(error), lasted))) => {
                tracing::warn!(stream = name, error = %format!("{error:#}"), "agent host stream failed");
                lasted
            }
            Err(error) => {
                tracing::warn!(stream = name, %error, "agent host stream task failed");
                std::time::Duration::ZERO
            }
        };
        // A stream that ran a good while before it ended starts its waits
        // over.
        if lasted >= MAX_RECONNECT_DELAY {
            entry.delay = INITIAL_RECONNECT_DELAY;
        }
        let after = entry.delay;
        entry.delay = next_reconnect_delay(entry.delay);
        open(running, &mut which, index, &entry.stream, after);
    }
}

/// How often a local host's process is looked at while connected.
const HOST_PROCESS_CHECK: std::time::Duration = std::time::Duration::from_secs(1);

/// Ends when the local host's process has gone, with why; a remote host's
/// connection is the only word on it, so then it never ends. A killed
/// host sends no close over the IPC socket, and one started again at the
/// same identity ignores what was meant for the old one: without this the
/// connection would end only once it gave up on a silent host
/// ([`GIVE_UP_AFTER`]).
async fn exited(process: Option<rho_rpc::OwnerWatch>) -> anyhow::Error {
    let Some(process) = process else {
        return futures::future::pending().await;
    };
    let mut interval = tokio::time::interval(HOST_PROCESS_CHECK);
    loop {
        interval.tick().await;
        match process.lives().await {
            Ok(true) => {}
            Ok(false) => return anyhow::anyhow!("the agent host process exited"),
            Err(error) => {
                return anyhow::Error::new(error).context("watch the local agent host process");
            }
        }
    }
}

/// The client's iroh identity, bound once and shared by every attached
/// agent host. One identity means one key for the user to recognize across
/// hosts, and each host still enrolls it separately over its own SSH login.
static CLIENT_ENDPOINT: tokio::sync::OnceCell<iroh::Endpoint> = tokio::sync::OnceCell::const_new();

async fn client_endpoint() -> anyhow::Result<iroh::Endpoint> {
    CLIENT_ENDPOINT
        .get_or_try_init(rho_rpc::bind_ephemeral_iroh_client)
        .await
        .cloned()
}

#[derive(Debug)]
struct EnrollmentPending;

impl std::fmt::Display for EnrollmentPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("iroh enrollment awaiting approval")
    }
}
impl std::error::Error for EnrollmentPending {}

/// The host in `runtime_dir`, over its IPC socket: the way it knows this
/// process is the user's own. With the connection comes the host process
/// it reached, to tell when that process has gone.
async fn connect_local(
    runtime_dir: &std::path::Path,
) -> anyhow::Result<(
    iroh::endpoint::Connection,
    iroh::Endpoint,
    rho_rpc::OwnerWatch,
)> {
    let paths = rho_rpc::protocol::RuntimePaths::new(Some(runtime_dir))?;
    let host = rho_rpc::local_host(&paths)?;
    // Before the dial: a host that restarts between the two is then the
    // old process gone, and the next dial reaches the new one.
    let process = rho_rpc::watch_local_host(&paths, host.routing).await?;
    let endpoint = client_endpoint().await?;
    let client_pq_id = endpoint
        .pq_id()
        .context("local iroh client endpoint has no ML-DSA-65 identity")?;
    let connection = rho_rpc::connect_host(
        &endpoint,
        host.routing,
        host.pq_id,
        rho_rpc::protocol::IROH_ALPN,
        Some(&paths),
    )
    .await?;
    match rho_rpc::authenticate_iroh_client(&connection, client_pq_id, None).await? {
        rho_iroh_auth::ClientAuthResult::Approved => Ok((connection, endpoint, process)),
        rho_iroh_auth::ClientAuthResult::Unavailable => {
            anyhow::bail!("the local agent host had no room for this window")
        }
        rho_iroh_auth::ClientAuthResult::EnrollmentRequired(_) => {
            Err(NeedsYou("did not trust this window".to_owned()).into())
        }
    }
}

async fn connect_iroh(
    host_id: iroh::EndpointId,
    host_pq_id: iroh::tls::PqIdentityId,
    access: &IrohAccess,
    events: &EventSink,
) -> anyhow::Result<(iroh::endpoint::Connection, iroh::Endpoint)> {
    let endpoint = match access {
        IrohAccess::Ssh {
            ssh_destination,
            remote_rho,
        } => {
            let endpoint = client_endpoint().await?;
            let client_pq_id = endpoint
                .pq_id()
                .context("ephemeral iroh client endpoint has no ML-DSA-65 identity")?;
            tracing::info!(
                destination = ssh_destination,
                "trusting ephemeral iroh client over SSH"
            );
            trust_in_memory_over_ssh(ssh_destination, remote_rho, client_pq_id).await?;
            tracing::info!(
                destination = ssh_destination,
                "ephemeral iroh client trusted over SSH"
            );
            endpoint
        }
        // A missed or declined touch retries automatically on reconnect
        // backoff; only a real FIDO error parks in `needs you`.
        IrohAccess::Fido | IrohAccess::Link { .. } => {
            crate::fido::endpoint()
                .await
                .map_err(|error| match crate::fido::refusal(&error) {
                    Some(reason) => NeedsYou(reason).into(),
                    None => error,
                })?
        }
    };
    let client_pq_id = endpoint
        .pq_id()
        .context("iroh client endpoint has no ML-DSA-65 identity")?;
    let pairing = match access {
        IrohAccess::Link { key } => Some(key),
        _ => None,
    };
    let connection = rho_rpc::connect_host(
        &endpoint,
        host_id,
        host_pq_id,
        rho_rpc::protocol::IROH_ALPN,
        None,
    )
    .await?;
    match rho_rpc::authenticate_iroh_client(&connection, client_pq_id, pairing).await? {
        rho_iroh_auth::ClientAuthResult::Approved => {}
        rho_iroh_auth::ClientAuthResult::EnrollmentRequired(code)
            if matches!(access, IrohAccess::Fido | IrohAccess::Link { .. }) =>
        {
            events.unbounded_send(ConnEvent::Unenrolled {
                command: format!("rho iroh approve --role client {code}"),
            })?;
            // The server closes after our auth ack. Keep the per-connection
            // code visible long enough for approval, without racing
            // a new code.
            let closed = CLOSED.notified();
            let retry_at = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            if !closing() {
                tokio::select! {
                    _ = async {
                        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), connection.closed()).await;
                        tokio::time::sleep_until(retry_at).await;
                    } => {}
                    _ = closed => {}
                }
            }
            return Err(EnrollmentPending.into());
        }
        // SSH said to trust this device, and the host still does not.
        rho_iroh_auth::ClientAuthResult::EnrollmentRequired(_) => {
            return Err(NeedsYou("did not trust this device after ssh".to_owned()).into());
        }
        rho_iroh_auth::ClientAuthResult::Unavailable => {
            anyhow::bail!("the agent host had no room for another client")
        }
    }
    Ok((connection, endpoint))
}

/// How long the SSH that has the host trust this device may take, from
/// dial to answer. SSH's own connect timeout is the part of it before the
/// host answers at all.
const SSH_TRUST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const SSH_CONNECT_TIMEOUT_SECS: u32 = 15;

async fn trust_in_memory_over_ssh(
    destination: &str,
    remote_rho: &str,
    pq_id: iroh::tls::PqIdentityId,
) -> anyhow::Result<()> {
    anyhow::ensure!(!destination.starts_with('-'), "invalid SSH destination");
    anyhow::ensure!(
        is_safe_remote_executable(remote_rho),
        "invalid remote rho executable path"
    );
    // A post-quantum identity's text form has a fixed safe alphabet even though
    // OpenSSH sends the remote argv through the login shell.
    let pq_id = pq_id.to_z32();
    // Nothing here can answer a password or a host key question: SSH
    // fails at once rather than waiting on a terminal nobody sees.
    let output = tokio::process::Command::new("ssh")
        .args(["-o", "BatchMode=yes", "-o"])
        .arg(format!("ConnectTimeout={SSH_CONNECT_TIMEOUT_SECS}"))
        .arg("--")
        .arg(destination)
        .args([remote_rho, "iroh", "trust-in-memory", &pq_id])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(SSH_TRUST_TIMEOUT, output)
        .await
        .map_err(|_| anyhow::anyhow!("ssh {destination} did not finish in time"))?
        .context("run SSH enrollment approval")?;
    if output.status.success() {
        return Ok(());
    }
    Err(ssh_failure(
        output.status.code(),
        &String::from_utf8_lossy(&output.stderr),
    ))
}

/// What a failed SSH trust says. SSH itself exits 255: when it could not
/// log in, the user has to mend the login (a key, a changed host key);
/// when it could not reach the host, the host is away. Any other exit is
/// the remote `rho` refusing, which a dial again will not change either.
fn ssh_failure(code: Option<i32>, stderr: &str) -> anyhow::Error {
    let said = stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("no reason given");
    const LOGIN_REFUSED: [&str; 5] = [
        "Permission denied",
        "Host key verification failed",
        "REMOTE HOST IDENTIFICATION HAS CHANGED",
        "Too many authentication failures",
        "no matching host key type",
    ];
    match code {
        Some(255) if LOGIN_REFUSED.iter().any(|refused| stderr.contains(refused)) => {
            NeedsYou(format!("refused the ssh login: {said}")).into()
        }
        Some(255) | None => anyhow::anyhow!("ssh: {said}"),
        Some(_) => NeedsYou(format!("refused this device over ssh: {said}")).into(),
    }
}

fn is_safe_remote_executable(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'+' | b'-')
        })
}

#[cfg(test)]
mod restart_tests;

#[cfg(test)]
mod shutdown_tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A sink that takes everything and never says it is closed, so the
    /// supervisor's own "nobody is listening" exit cannot be what ends the
    /// loop here.
    /// It counts the dials that ended, by the supervisor asking after each
    /// whether anyone still listens: a host away is said only once.
    /// It keeps what each refusal said.
    #[derive(Default)]
    struct Listening(std::sync::atomic::AtomicUsize, Mutex<Vec<String>>);

    impl crate::HostSink for Listening {
        fn send(&self, event: crate::HostEvent) -> Result<(), crate::SinkClosed> {
            if let ConnEvent::Refused(reason) = event.event {
                self.1.lock().unwrap().push(reason);
            }
            Ok(())
        }

        fn is_closed(&self) -> bool {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            false
        }
    }

    /// Quit has to end the supervisor while the runtime is still there.
    /// A supervisor waiting out its reconnect delay is inside
    /// `tokio::time::sleep`, and a sleep polled after its runtime starts
    /// shutting down panics in tokio's timer, which is what a real quit was
    /// doing on a worker thread.
    ///
    /// The dial fails at once (no host ever ran there), so the loop is
    /// in the delay within a few milliseconds; `retry_now` dials again
    /// inside it, and `close` has to bring it out well before the 500ms
    /// that delay would otherwise take.
    ///
    /// After that, a host that refuses this device is dialled again only
    /// when the user says so: a security key this process cannot use (no
    /// database for its credential) asks once, not every few seconds.
    ///
    /// One test, in a process of its own: `close` is process-wide, and
    /// would end every other test's supervisor caught in it.
    #[test]
    fn retry_and_close_cut_a_supervisors_reconnect_delay_short() {
        const ALONE: &str = "RHO_AGENT_HOSTS_TEST_CLOSE_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let ran = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "connection::shutdown_tests::retry_and_close_cut_a_supervisors_reconnect_delay_short",
                    "--nocapture",
                ])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&ran.stdout);
            assert!(
                ran.status.success() && said.contains("1 passed"),
                "{said}{}",
                String::from_utf8_lossy(&ran.stderr)
            );
            return;
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let runtime_dir = directory.path().join("nothing");
        let start = |target| {
            let listening = Arc::new(Listening::default());
            let events = EventSink {
                host: crate::HostId(0),
                events: listening.clone(),
            };
            let retry = Arc::new(tokio::sync::Notify::new());
            let supervisor = supervise(
                target,
                events,
                Vec::new(),
                Arc::new(Mutex::new(None)),
                retry.clone(),
            );
            (listening, retry, supervisor)
        };
        let dials = |listening: &Listening| listening.0.load(std::sync::atomic::Ordering::SeqCst);
        let ms = std::time::Duration::from_millis;

        let (listening, retry, supervisor) = start(crate::AttachTarget::Local { runtime_dir });
        let ended = runtime.block_on(async {
            let task = tokio::spawn(supervisor);
            // Long enough for the failed dial and the events that follow it,
            // short enough to be inside the 500ms delay.
            tokio::time::sleep(ms(50)).await;
            assert_eq!(dials(&listening), 1, "one dial, then the delay");
            retry.notify_waiters();
            tokio::time::sleep(ms(50)).await;
            assert_eq!(
                dials(&listening),
                2,
                "the retry dialed again inside the delay"
            );
            close();
            tokio::time::timeout(ms(200), task).await
        });
        reopen();

        assert!(
            ended.is_ok(),
            "the supervisor ends when quit closes it, rather than sleeping on"
        );

        let (refusing, retry_refused, supervisor) = start(crate::AttachTarget::Iroh {
            endpoint_id: iroh::SecretKey::from([9; 32]).public(),
            pq_id: iroh::tls::PqSecretKey::from_bytes(&[9; 32]).id(),
            access: crate::IrohAccess::Fido,
        });
        runtime.block_on(async {
            let task = tokio::spawn(supervisor);
            tokio::time::sleep(ms(50)).await;
            assert_eq!(dials(&refusing), 1);
            assert_eq!(
                *refusing.1.lock().unwrap(),
                ["cannot use your security key: FIDO client database not initialized"]
            );
            // Past the 500ms and 1s an away host waits.
            tokio::time::sleep(ms(1700)).await;
            assert_eq!(dials(&refusing), 1, "a refusal waits for the user");
            retry_refused.notify_waiters();
            tokio::time::sleep(ms(50)).await;
            assert_eq!(dials(&refusing), 2, "the user's retry dials again");
            assert_eq!(refusing.1.lock().unwrap().len(), 2);
            task.abort();
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        ConnEvent, Ended, INITIAL_RECONNECT_DELAY, MAX_RECONNECT_DELAY, Quiet, Refusal, Said,
        abort_tasks, next_reconnect_delay, refusal, ssh_failure,
    };

    /// A host that goes quiet is said to once, however long it stays
    /// quiet, and once more when it speaks again; a host heard from just
    /// inside the notice is never quiet.
    #[test]
    fn a_quiet_host_is_said_once_until_it_speaks() {
        let start = tokio::time::Instant::now();
        let at = |seconds: u64| start + std::time::Duration::from_secs(seconds);
        let name = |event: Option<ConnEvent>| match event {
            None => "",
            Some(ConnEvent::Recovering) => "recovering",
            Some(ConnEvent::Recovered) => "recovered",
            Some(_) => "other",
        };
        let mut quiet = Quiet::new(10, start);
        // Heard at 6s, so 12s is still within the notice of it.
        let heard: Vec<&str> = [(1, 10), (6, 11), (12, 11)]
            .into_iter()
            .map(|(second, packets)| name(quiet.observe(packets, at(second))))
            .collect();
        assert_eq!(heard, ["", "", ""]);
        let heard: Vec<&str> = (13..40)
            .map(|second| name(quiet.observe(11, at(second))))
            .filter(|said| !said.is_empty())
            .collect();
        assert_eq!(heard, ["recovering"], "said once through 27 silent seconds");
        assert_eq!(name(quiet.observe(12, at(40))), "recovered");
        assert_eq!(name(quiet.observe(12, at(41))), "");
        // Given up ten seconds after it was last heard, not before.
        assert!(!quiet.given_up(at(40) + std::time::Duration::from_millis(9_999)));
        assert!(quiet.given_up(at(50)));
    }

    /// A connection that gave up on a silent host reads `not answering`;
    /// one that ended any other way after the host answered reads
    /// `connection lost`; a dial that timed out before it is unreached.
    #[test]
    fn a_connection_given_up_on_reads_not_answering() {
        let closed = |reason: iroh::endpoint::ConnectionError| {
            anyhow::Error::new(reason).context("the connection closed")
        };
        let timed_out = closed(iroh::endpoint::ConnectionError::TimedOut);
        let reset = closed(iroh::endpoint::ConnectionError::Reset);
        assert_eq!(Ended::of(&timed_out, true), Ended::Silent);
        assert_eq!(Ended::of(&reset, true), Ended::Lost);
        assert_eq!(Ended::of(&timed_out, false), Ended::Unreached);
        assert_eq!(Ended::of(&super::Silent.into(), true), Ended::Silent);

        let mut said = Said::Nothing;
        assert!(matches!(
            said.hear(None, Ended::Silent),
            Some(ConnEvent::Disconnected(reason)) if reason == "not answering"
        ));
    }

    /// A missed security key touch is not a `needs you` refusal — the
    /// supervisor keeps retrying automatically; a broken portal or
    /// uninitialized FIDO database still parks in `needs you`.
    #[test]
    fn a_missed_security_key_touch_retries_instead_of_parking() {
        let declined = crate::fido::declined_error();
        assert_eq!(crate::fido::refusal(&declined), None);
        assert_eq!(refusal(&declined), None);

        let broken = anyhow::anyhow!("FIDO client database not initialized");
        let reason = crate::fido::refusal(&broken).expect("hard FIDO error parks");
        assert_eq!(
            refusal(&super::NeedsYou(reason.clone()).into()),
            Some(Refusal::User(reason))
        );
    }

    /// SSH's own failures are told apart by what it said: a login refused
    /// needs the user, a host not reached is away; the remote `rho`
    /// refusing needs the user too.
    #[test]
    fn a_refused_ssh_login_needs_the_user_and_an_unreached_host_is_away() {
        let refused = |code, stderr: &str| match refusal(&ssh_failure(code, stderr)) {
            Some(Refusal::User(reason)) => Some(reason),
            other => panic!("not the user's to mend: {other:?}"),
        };
        assert_eq!(
            refused(
                Some(255),
                "Warning: something\nlab: Permission denied (publickey).\n"
            )
            .as_deref(),
            Some("refused the ssh login: lab: Permission denied (publickey).")
        );
        assert_eq!(
            refused(Some(255), "Host key verification failed.").as_deref(),
            Some("refused the ssh login: Host key verification failed.")
        );
        assert_eq!(
            refused(Some(1), "rho: unknown command trust-in-memory\n").as_deref(),
            Some("refused this device over ssh: rho: unknown command trust-in-memory")
        );
        for unreached in [
            "ssh: connect to host lab port 22: Connection timed out",
            "ssh: Could not resolve hostname lab: Name or service not known",
        ] {
            let error = ssh_failure(Some(255), unreached);
            assert_eq!(refusal(&error), None, "{unreached}");
            assert_eq!(format!("{error}"), format!("ssh: {unreached}"));
        }
        assert_eq!(refusal(&ssh_failure(None, "")), None, "killed by a signal");
    }

    /// The wire a host speaks is said in the window's words.
    #[test]
    fn a_host_on_another_wire_needs_the_user() {
        let error = anyhow::Error::new(rho_rpc::WireMismatch {
            host: "rho/ui/72".into(),
            ours: "rho/ui/73".into(),
        })
        .context("dial");
        assert_eq!(
            refusal(&error),
            Some(Refusal::Wire(
                "speaks rho/ui/72 · this window speaks rho/ui/73".into()
            ))
        );
        assert_eq!(refusal(&anyhow::anyhow!("timed out")), None);
    }

    /// An update on either side mends a host on another wire, so it is
    /// dialled again by itself, slowly, and says it needs you until a dial
    /// gets through, even while it restarts to update; a refusal only the
    /// user can mend waits for them, and the host is away once it cannot
    /// be reached after their retry.
    #[test]
    fn a_host_on_another_wire_is_dialled_again_and_needs_you_until_it_answers() {
        let wire = Refusal::Wire("speaks rho/ui/72 · this window speaks rho/ui/73".into());
        let login = Refusal::User("refused the ssh login: Permission denied".into());
        assert_eq!(wire.redial(), Some(std::time::Duration::from_secs(300)));
        assert_eq!(login.redial(), None, "the next dial is the user's");

        let words = |heard: Option<ConnEvent>| match heard {
            None => None,
            Some(ConnEvent::Refused(reason)) => Some(format!("needs you · {reason}")),
            Some(ConnEvent::Disconnected(reason)) => Some(format!("away · {reason}")),
            Some(_) => panic!("neither refused nor away"),
        };
        let mut said = Said::Nothing;
        assert_eq!(
            words(said.hear(Some(&wire), Ended::Unreached)).as_deref(),
            Some("needs you · speaks rho/ui/72 · this window speaks rho/ui/73")
        );
        assert_eq!(
            words(said.hear(None, Ended::Unreached)),
            None,
            "restarting to update"
        );
        assert_eq!(said, Said::Refused(wire.clone()), "still needs you");
        assert_eq!(
            words(said.hear(None, Ended::Lost)).as_deref(),
            Some("away · connection lost"),
            "a dial got through"
        );

        let mut said = Said::Nothing;
        said.hear(Some(&login), Ended::Unreached);
        assert_eq!(
            words(said.hear(None, Ended::Unreached)).as_deref(),
            Some("away · cannot reach the host")
        );
        assert!(
            said.hear(None, Ended::Unreached).is_none(),
            "away is said once"
        );
    }

    /// A stream that keeps failing opens again by itself, waiting longer
    /// each time, and the others carry on without opening again: a fault
    /// in one, the ledger's sync, takes nothing else down.
    #[test]
    fn a_failing_stream_opens_again_alone() {
        struct Counted {
            opened: Arc<std::sync::atomic::AtomicUsize>,
            fails: bool,
        }
        impl crate::HostStream for Counted {
            fn name(&self) -> &'static str {
                "counted"
            }
            fn run(
                &self,
                _dialer: crate::Dialer,
            ) -> futures::future::BoxFuture<'static, anyhow::Result<()>> {
                let opened = self.opened.clone();
                let fails = self.fails;
                Box::pin(async move {
                    opened.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    match fails {
                        true => anyhow::bail!("ledger gap"),
                        false => futures::future::pending().await,
                    }
                })
            }
        }
        let counted = |fails| {
            let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let stream: Arc<dyn crate::HostStream> = Arc::new(Counted {
                opened: opened.clone(),
                fails,
            });
            (opened, stream)
        };
        let (ledger_opened, ledger) = counted(true);
        let (chat_opened, chat) = counted(false);
        let opened = |count: &Arc<std::sync::atomic::AtomicUsize>| {
            count.load(std::sync::atomic::Ordering::SeqCst)
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let (to_host, _host) = tokio::sync::mpsc::unbounded_channel();
                let dialer = super::ChannelDialer::InProcess(to_host);
                let mut running = tokio::task::JoinSet::new();
                let streams = [ledger, chat];
                let kept = super::keep_streams(&streams, dialer, &mut running);
                // Opened at once, then again after 0.5s, 1s and 2s: four
                // by 3.6s, and the fifth at 7.5s.
                let within = tokio::time::timeout(std::time::Duration::from_millis(3600), kept);
                assert!(within.await.is_err(), "it runs until dropped");
                assert_eq!(opened(&ledger_opened), 4);
                assert_eq!(opened(&chat_opened), 1, "the others stay as they were");
                running.abort_all();
            });
    }

    #[test]
    fn reconnect_backoff_caps_at_ten_seconds() {
        let mut delay = INITIAL_RECONNECT_DELAY;
        for _ in 0..10 {
            delay = next_reconnect_delay(delay);
        }
        assert_eq!(delay, MAX_RECONNECT_DELAY);
        assert_eq!(next_reconnect_delay(delay), MAX_RECONNECT_DELAY);
    }

    #[test]
    fn session_teardown_aborts_and_awaits_child_tasks() {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
                struct Dropped(Arc<std::sync::atomic::AtomicBool>);
                impl Drop for Dropped {
                    fn drop(&mut self) {
                        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
                let guard = Dropped(Arc::clone(&dropped));
                let mut tasks = tokio::task::JoinSet::new();
                tasks.spawn(async move {
                    let _guard = guard;
                    futures::future::pending::<()>().await;
                });
                tokio::task::yield_now().await;

                abort_tasks(&mut tasks).await;

                assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
                assert!(tasks.is_empty());
            });
    }
}
