//! The agent host's worksets and the agents loaded in them.
//!
//! The pool owns one process per workset
//! ([ARCH-agent-host](../../specs/ARCH-agent-host.md)), the id → loaded-agent
//! map, and the answers to each workset's `_rho` calls. The store is the truth
//! about worksets, agents and chat; the pool holds only what runs.

mod gccp;
mod mail;
mod naming;
mod starts;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Context as _;
pub use gccp::{
    Envelope, MAX_BODY_LEN, MessageResult, RETRY_WAITS, Reason, Transport, WIRE_MAX_BODY_LEN,
};
use rho_agent_types::{AgentId, ChatSeq, ContentPart, Message, MessageId, UnixMs, WorksetKind};
use rho_db::RhoDb;
use rho_fs_view::{Layout, WorksetId, Worksets};
use tokio::sync::Mutex;

use super::AgentClient;
use crate::db::{AgentReadTxnExt as _, AgentWriteTxnExt as _};
use crate::inference::Accounts;
use crate::ipc::protocol::Control;
use crate::ipc::workset::{ChatKind, PyReply, PyRequest};
use crate::log::{AGENT_USAGE_BUCKET_MS, AgentUsageBucket};
use crate::record::{AgentSpec, Event, Record, Runtime};
use crate::store::{
    GccpWrite as _, LabelRead as _, LabelWrite as _, MailRead as _, MailWrite as _, StoreRead as _,
    StoreWrite as _,
};
use crate::{AgentStatus, InferenceState, RuntimeState};

/// How many agents stay loaded. Past this the least recently used one
/// that is settled and nobody is looking at is dropped; its log is the
/// whole of it, so nothing is lost.
pub const MAX_LOADED: usize = 100;
/// How long a `_rho.inbox` call waits for a message before it answers with
/// none. A handoff answers it at once instead.
const INBOX_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// Why the host refuses a reply in a thread whose agents are gone: the
/// user's window says it on the echo line.
pub const NO_AGENT: &str = "no agent in this thread";

#[derive(Default)]
struct ExecutionSlot {
    admission: Arc<tokio::sync::RwLock<()>>,
    process: Mutex<Option<Arc<crate::host::Process>>>,
}
pub struct AgentPool {
    processes: Mutex<HashMap<WorksetId, Arc<ExecutionSlot>>>,
    db: RhoDb,
    inference: Accounts,
    /// The worksets' directories, named by the agent host rather than
    /// resolved here: a library does not reach for the user's state
    /// directory.
    worksets: Arc<Worksets>,
    /// The Claude configuration agents run against, named by the agent host for
    /// the same reason as `worksets`: a library that resolves `$HOME` puts
    /// every caller on the user's live `~/.claude`.
    claude: rho_claude::accounts::ClaudePaths,
    /// The host's `init.py`, run by each workset process at its start.
    init: Option<camino::Utf8PathBuf>,
    /// The host's iroh endpoint id, once it has one: where GCCP reaches its
    /// agents.
    endpoint: std::sync::OnceLock<rho_agent_types::EndpointId>,
    /// The GCCP messages taken last, so that one sent again is not given to
    /// its agent twice.
    gccp_stored: std::sync::Mutex<gccp::Stored>,
    /// What carries GCCP messages out, while the host's endpoint is up, and
    /// the waits before the tries after the first.
    gccp_transport: std::sync::Mutex<Option<gccp::Carrier>>,
    agents: Mutex<HashMap<AgentId, AgentClient>>,
    /// Loaded agents, least recently used first. Touched by every load.
    recent: std::sync::Mutex<std::collections::VecDeque<AgentId>>,
    /// Every GUI connection's statuses still to send.
    statuses: std::sync::Mutex<Vec<std::sync::Weak<Statuses>>>,
    /// What each agent is doing as its status last said, and since when:
    /// the one clock every device reads an agent's age by.
    doing: std::sync::Mutex<HashMap<AgentId, rho_agent_types::Doing>>,
    mail: mail::Mail,
    /// Orders thread starts and label changes, so two devices cannot both
    /// start one thread or register one name.
    starts: Mutex<()>,
    /// Per-id activation serialization; unrelated cold loads remain
    /// concurrent, while one persisted agent can never restore two loops.
    load_locks: Mutex<HashMap<AgentId, Arc<Mutex<()>>>>,
    usage: Mutex<HashMap<(AgentId, u64), AgentUsageBucket>>,
    /// The first agent the running `Eval` of a workset created, once it
    /// created one.
    first_agent: std::sync::Mutex<HashMap<WorksetId, Option<AgentId>>>,
    /// A handoff is waiting for every request to be answered: a long
    /// `inbox` wait answers empty at once, and Python asks again of the
    /// next host.
    handing: tokio::sync::watch::Sender<bool>,
}

/// One GUI connection's statuses still to send: the latest of each loaded
/// agent whose status changed since the connection last took them. A newer
/// status replaces an unsent one, so a slow connection holds at most one
/// per agent and never falls behind.
#[derive(Default)]
pub struct Statuses {
    unsent: std::sync::Mutex<HashMap<AgentId, Shown>>,
    changed: tokio::sync::Notify,
}

/// A loaded agent's status as a connection is told it, and since when the
/// agent has been doing what the status says.
#[derive(Clone, Debug)]
pub struct Shown {
    pub runtime: RuntimeState,
    pub since: UnixMs,
}

impl Statuses {
    /// Every status not yet taken.
    pub fn take(&self) -> HashMap<AgentId, Shown> {
        std::mem::take(&mut *self.unsent.lock().expect("poison"))
    }

    /// Resolves once a status arrives after the last wait.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }

    fn put(&self, agent_id: AgentId, shown: Shown) {
        self.unsent.lock().expect("poison").insert(agent_id, shown);
        self.changed.notify_one();
    }
}

/// When the agent started what `runtime` says it does: `now`, unless its
/// last status said it was doing it already. A retry streak keeps the
/// start its runtime gives: its attempts show as working in between.
fn stamp(
    doing: &mut HashMap<AgentId, rho_agent_types::Doing>,
    agent_id: AgentId,
    runtime: &RuntimeState,
    now: UnixMs,
) -> UnixMs {
    let activity = runtime.activity();
    let held = doing.entry(agent_id).or_insert(rho_agent_types::Doing {
        activity,
        since: now,
    });
    if held.activity != activity {
        *held = rho_agent_types::Doing {
            activity,
            since: now,
        };
    }
    // The runtime knows when a streak or a stop began; the host only when
    // it heard of it, and two stops can reach it as one.
    let said = match runtime.inference {
        InferenceState::Retrying { since, .. } => Some(since),
        InferenceState::Failed { since, .. } | InferenceState::Lost { since, .. } => since,
        _ => None,
    };
    if let Some(since) = said {
        held.since = since;
    }
    held.since
}

/// The agents `agent` spawned, and those they spawned, nearest first: each
/// names its spawner in its `parent` prop (a child, an advisor) or its
/// `started_by` (an engineer it started in a thread of its own). One that
/// archived itself is done, and is left out.
fn spawned_by(heads: &[(AgentId, crate::store::AgentHead)], agent: AgentId) -> Vec<AgentId> {
    let spawner = |head: &crate::store::AgentHead| {
        let props = &head.spec.props;
        props
            .get("parent")
            .or_else(|| props.get("started_by"))
            .and_then(|handle| rho_agent_types::parse_full_handle(handle))
    };
    let mut found: Vec<AgentId> = Vec::new();
    let mut seen = std::collections::HashSet::from([agent]);
    let mut next = 0;
    let mut spawners = vec![agent];
    while next < spawners.len() {
        let of = spawners[next];
        next += 1;
        for (id, head) in heads {
            if spawner(head) == Some(of) && seen.insert(*id) {
                spawners.push(*id);
                if !head.native.archived {
                    found.push(*id);
                }
            }
        }
    }
    found
}

/// The `origin` prop of an agent started from `message`, shared with the
/// notebook (`rho.chat.origin`) and the window.
pub(crate) fn origin_prop(message: MessageId) -> String {
    format!("chat:{}", message.0.0)
}

/// The message an `origin` prop names.
pub(crate) fn origin_message(prop: &str) -> anyhow::Result<MessageId> {
    prop.strip_prefix("chat:")
        .and_then(|seq| seq.parse::<u64>().ok())
        .map(|seq| MessageId(rho_agent_types::ChatSeq(seq)))
        .with_context(|| format!("invalid message origin: {prop:?}"))
}

/// Whether an agent doing `activity` has a turn in hand, which a host
/// going down would lose.
fn has_turn(activity: rho_agent_types::Activity) -> bool {
    matches!(
        activity,
        rho_agent_types::Activity::Working | rho_agent_types::Activity::Retrying
    )
}

/// What code the GUI ran printed, its traceback if it raised, and the
/// first agent it created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evaluated {
    pub output: String,
    pub error: Option<String>,
    pub agent: Option<AgentId>,
}

/// Why a requested host directory cannot be used. Callers may describe
/// it with the name the user gave this host.
#[derive(Debug)]
pub struct HostDirectoryError {
    path: camino::Utf8PathBuf,
    reason: DirectoryProblem,
}

#[derive(Debug)]
enum DirectoryProblem {
    Relative,
    Missing,
    NotDirectory,
    Unreadable(std::io::Error),
}

impl std::fmt::Display for HostDirectoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = &self.path;
        match &self.reason {
            DirectoryProblem::Relative => write!(f, "{path} is not an absolute path"),
            DirectoryProblem::Missing => write!(f, "{path} does not exist"),
            DirectoryProblem::NotDirectory => write!(f, "{path} is not a directory"),
            DirectoryProblem::Unreadable(error) => write!(f, "cannot read {path}: {error}"),
        }
    }
}

impl std::error::Error for HostDirectoryError {}

fn check_host_directory(path: &camino::Utf8Path) -> Result<(), HostDirectoryError> {
    let reason = if !path.is_absolute() {
        DirectoryProblem::Relative
    } else {
        match std::fs::metadata(path) {
            Ok(info) if info.is_dir() => return Ok(()),
            Ok(_) => DirectoryProblem::NotDirectory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => DirectoryProblem::Missing,
            Err(error) => DirectoryProblem::Unreadable(error),
        }
    };
    Err(HostDirectoryError {
        path: path.to_owned(),
        reason,
    })
}

impl AgentPool {
    /// Opens the pool over `db`, initializing its tables.
    pub async fn new(
        db: RhoDb,
        inference: Accounts,
        worksets: Arc<Worksets>,
        claude: rho_claude::accounts::ClaudePaths,
        init: Option<camino::Utf8PathBuf>,
    ) -> Arc<Self> {
        crate::db::prepare(&db).await;
        // The account agents run on has to exist before the first spawn.
        let account = db.read().claude_account();
        if let Err(error) = claude.bootstrap(&account) {
            panic!("Claude account {account} could not be prepared: {error:#}");
        }
        let pool = Arc::new(Self {
            processes: Mutex::new(HashMap::new()),
            db,
            inference: inference.clone(),
            worksets,
            claude,
            init,
            endpoint: std::sync::OnceLock::new(),
            gccp_stored: std::sync::Mutex::default(),
            gccp_transport: std::sync::Mutex::default(),
            agents: Mutex::new(HashMap::new()),
            recent: std::sync::Mutex::new(std::collections::VecDeque::new()),
            statuses: std::sync::Mutex::new(Vec::new()),
            doing: std::sync::Mutex::new(HashMap::new()),
            mail: mail::Mail::default(),
            starts: Mutex::new(()),
            load_locks: Mutex::new(HashMap::new()),
            usage: Mutex::new(HashMap::new()),
            first_agent: std::sync::Mutex::default(),
            handing: tokio::sync::watch::Sender::new(false),
        });
        pool.restore_flash_expiry().await;
        let weak = Arc::downgrade(&pool);
        tokio::spawn(async move {
            let mut interval =
                tokio::time::interval(std::time::Duration::from_millis(AGENT_USAGE_BUCKET_MS));
            interval.tick().await;
            loop {
                interval.tick().await;
                let Some(pool) = weak.upgrade() else {
                    break;
                };
                pool.flush_agent_usage(None).await;
            }
        });
        pool
    }

    async fn execution_slot(&self, workset: WorksetId) -> Arc<ExecutionSlot> {
        self.processes
            .lock()
            .await
            .entry(workset)
            .or_default()
            .clone()
    }

    /// The process of an agent's workset, started if it is not running.
    pub async fn execution(
        self: &Arc<Self>,
        agent: AgentId,
    ) -> anyhow::Result<Arc<crate::host::Process>> {
        let workset = self.workset_of(agent)?;
        let slot = self.execution_slot(workset).await;
        let _admission = slot.admission.clone().read_owned().await;
        self.process(workset).await
    }

    /// The one agent of the host, in any workset, whose id starts with
    /// `prefix`: agents name each other by a short prefix of the id.
    fn resolve_agent(&self, prefix: &str) -> anyhow::Result<AgentId> {
        anyhow::ensure!(!prefix.is_empty(), "no agent id given");
        let found = self
            .db
            .read()
            .agents()
            .into_iter()
            .map(|(agent, _)| agent)
            .filter(|agent| agent.encoded().starts_with(prefix))
            .collect::<Vec<_>>();
        match found[..] {
            [agent] => Ok(agent),
            [] => anyhow::bail!("no agent {prefix} on this host"),
            _ => anyhow::bail!("{prefix} names {} agents; give more of its id", found.len()),
        }
    }

    fn workset_of(&self, agent: AgentId) -> anyhow::Result<WorksetId> {
        Ok(self
            .db
            .read()
            .agent(agent)
            .context("agent was deleted or does not exist")?
            .workset)
    }

    pub async fn executions(&self) -> Vec<Arc<crate::host::Process>> {
        let slots = self
            .processes
            .lock()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut processes = Vec::new();
        for slot in slots {
            if let Some(process) = slot
                .process
                .lock()
                .await
                .as_ref()
                .filter(|process| !*process.closed.borrow())
            {
                processes.push(process.clone());
            }
        }
        processes
    }

    /// The workset's process, started if it is not running: its view, its
    /// root, and the host's `init.py`.
    pub(crate) async fn process(
        self: &Arc<Self>,
        workset: WorksetId,
    ) -> anyhow::Result<Arc<crate::host::Process>> {
        let slot = self.execution_slot(workset).await;
        let mut process = slot.process.lock().await;
        if let Some(process) = process.as_ref().filter(|process| !*process.closed.borrow()) {
            return Ok(process.clone());
        }
        let head = self
            .db
            .read()
            .workset(workset)
            .context("workset was deleted or does not exist")?;
        let kind = head.kind;
        let directory = self.worksets.open_workset(workset).await?;
        let root = workset_root(&kind);
        let layout = match kind {
            WorksetKind::Isolated => Layout::workset(&directory)?,
            WorksetKind::Host { .. } => Layout {
                state: directory.state_dir()?,
                ..Layout::host(&self.worksets)
            },
        };
        let started = crate::host::Process::start(
            self,
            workset,
            head.props,
            layout,
            root,
            self.init.clone(),
            self.claude.clone(),
            slot.admission.clone(),
            self.python_handler(workset),
        )
        .await?;
        *process = Some(started.clone());
        Ok(started)
    }

    /// Start the workset's process in the background, so its policy runs:
    /// a message just arrived for one of its agents.
    fn wake_workset(self: &Arc<Self>, workset: WorksetId) {
        let pool = self.clone();
        tokio::spawn(async move {
            let slot = pool.execution_slot(workset).await;
            let _admission = slot.admission.clone().read_owned().await;
            if let Err(error) = pool.process(workset).await {
                eprintln!("rho-agent: starting workset {workset}: {error:#}");
            }
        });
    }

    /// Readies every workset process for a re-executed agent host to take
    /// over and describes them for it. The host stops reading worker
    /// requests and keeps reading everything else until every request it
    /// started, anywhere, is answered: one may wait on a frame from another
    /// workset. Then it stops reading altogether. If that takes too long,
    /// all carry on and this errs.
    pub async fn hand_over(&self) -> anyhow::Result<Vec<crate::host::Handed>> {
        let slots = self
            .processes
            .lock()
            .await
            .iter()
            .map(|(workset, slot)| (*workset, slot.clone()))
            .collect::<Vec<_>>();
        let mut processes = Vec::new();
        for (workset, slot) in slots {
            if let Some(process) = slot
                .process
                .lock()
                .await
                .as_ref()
                .filter(|process| !*process.closed.borrow())
            {
                processes.push((workset, process.clone()));
            }
        }
        let idle = || async {
            while !processes.iter().all(|(_, process)| process.idle()) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        let handed = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            futures::future::try_join_all(
                processes.iter().map(|(_, process)| process.stop_requests()),
            )
            .await?;
            self.handing.send_replace(true);
            idle().await;
            futures::future::try_join_all(
                processes.iter().map(|(_, process)| process.stop_reading()),
            )
            .await?;
            futures::future::try_join_all(
                processes
                    .iter()
                    .map(|(workset, process)| process.hand(*workset)),
            )
            .await
        })
        .await
        .context("workset processes did not settle")
        .flatten();
        if handed.is_err() {
            self.handing.send_replace(false);
            for (_, process) in &processes {
                process.resume();
            }
        }
        handed
    }

    /// Undoes a [`AgentPool::hand_over`] whose exec failed.
    pub async fn resume(&self) {
        self.handing.send_replace(false);
        for process in self.executions().await {
            process.resume();
        }
    }
    /// Replaces a workset's process with one of this agent host's build and
    /// loads its agents again there. Unforced, only a stale process with
    /// nothing running is replaced: every agent retires, and no terminal
    /// or shell is open. Forced, whatever runs there ends. Says
    /// whether it replaced one.
    pub async fn restart_workset(
        self: &Arc<Self>,
        workset: WorksetId,
        force: bool,
    ) -> anyhow::Result<bool> {
        let slot = self.execution_slot(workset).await;
        let admission = slot.admission.clone().write_owned().await;
        let mut current = slot.process.lock().await;
        let Some(process) = current.clone().filter(|process| !*process.closed.borrow()) else {
            return Ok(false);
        };
        if !force && !(process.stale() && process.quiet().await?) {
            return Ok(false);
        }
        let ids = process
            .agents
            .lock()
            .expect("poison")
            .keys()
            .copied()
            .collect::<Vec<_>>();
        let mut agents = Vec::new();
        for agent_id in &ids {
            let lock = self
                .load_locks
                .lock()
                .await
                .entry(*agent_id)
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone();
            let loading = lock.lock_owned().await;
            if let Some(agent) = self.agents.lock().await.get(agent_id).cloned() {
                agents.push((*agent_id, agent, loading));
            }
        }
        let mut replace = true;
        if !force {
            // Asking first leaves no agent retired, and so frozen, when
            // another still has work; retirement then only confirms.
            if !agents.iter().all(|(_, agent, _)| agent.settled()) {
                return Ok(false);
            }
            // One that took on work meanwhile keeps the process; those
            // retired already are frozen and load again in it.
            if let Some(busy) =
                futures::future::join_all(agents.iter().map(|(_, agent, _)| agent.retire()))
                    .await
                    .iter()
                    .position(Result::is_err)
            {
                agents.remove(busy);
                replace = false;
            }
        }
        futures::future::join_all(agents.iter().map(|(_, agent, _)| agent.shutdown())).await;
        {
            let mut loaded = self.agents.lock().await;
            let mut recent = self.recent.lock().expect("poison");
            for (agent_id, _, _) in &agents {
                loaded.remove(agent_id);
                recent.retain(|id| id != agent_id);
            }
        }
        if replace {
            process.shutdown().await;
            *current = None;
        }
        let ids = agents
            .iter()
            .map(|(agent_id, _, _)| *agent_id)
            .collect::<Vec<_>>();
        drop((current, admission, agents));
        let mut reload_error = None;
        for agent_id in ids {
            if let Err(error) = self.load(agent_id).await {
                let error = error.context(format!("reload agent {}", agent_id.encoded()));
                eprintln!("rho-agent: {error:#}");
                reload_error.get_or_insert(error);
            }
        }
        if let Some(error) = reload_error {
            return Err(error);
        }
        Ok(replace)
    }

    /// User-requested recovery must work without the workset's Python. A
    /// failed or unloaded selected agent is loaded even if there was no live
    /// worker to replace. Saved tool calls are not replayed.
    pub async fn restart_agent_workset(self: &Arc<Self>, agent: AgentId) -> anyhow::Result<()> {
        let workset = self.workset_of(agent)?;
        self.restart_workset(workset, true).await?;
        self.load(agent).await?;
        Ok(())
    }

    /// Replaces stale workset processes as they fall quiet, checking every
    /// minute.
    pub fn replace_stale_worksets(self: &Arc<Self>) {
        let pool = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                interval.tick().await;
                let Some(pool) = pool.upgrade() else { return };
                let slots = pool
                    .processes
                    .lock()
                    .await
                    .iter()
                    .map(|(workset, slot)| (*workset, slot.clone()))
                    .collect::<Vec<_>>();
                for (workset, slot) in slots {
                    let stale = slot
                        .process
                        .lock()
                        .await
                        .as_ref()
                        .is_some_and(|process| process.stale() && !*process.closed.borrow());
                    if !stale {
                        continue;
                    }
                    let label = format!("workset {workset}");
                    match pool.restart_workset(workset, false).await {
                        Ok(true) => eprintln!("rho-agent: replaced stale {label}"),
                        Ok(false) => {}
                        Err(error) => eprintln!("rho-agent: replacing stale {label}: {error:#}"),
                    }
                }
            }
        });
    }

    /// Takes over the workset processes, and their agents, that the agent
    /// host this one re-executed handed over.
    pub async fn adopt(self: &Arc<Self>, handed: Vec<crate::host::Handed>) {
        for handed in handed {
            if let Err(error) = self.adopt_process(&handed).await {
                let label = format!("workset {}", handed.workset);
                eprintln!("rho-agent: not taking over {label}: {error:#}");
            }
        }
    }

    async fn adopt_process(self: &Arc<Self>, handed: &crate::host::Handed) -> anyhow::Result<()> {
        let slot = self.execution_slot(handed.workset).await;
        let process = crate::host::Process::adopt(
            self,
            handed,
            slot.admission.clone(),
            self.python_handler(handed.workset),
        )
        .await?;
        *slot.process.lock().await = Some(process.clone());
        for &agent_id in &handed.agents {
            match AgentClient::adopt(self, agent_id, process.clone()).await {
                Ok(agent) => {
                    agent.tell_tail();
                    self.agents.lock().await.insert(agent_id, agent);
                    self.touch(agent_id);
                }
                Err(error) => eprintln!(
                    "rho-agent: not taking over {}: {error:#}",
                    agent_id.encoded()
                ),
            }
        }
        process.resume();
        Ok(())
    }

    pub fn worksets(&self) -> &Arc<Worksets> {
        &self.worksets
    }

    pub fn db(&self) -> &RhoDb {
        &self.db
    }

    pub async fn record_agent_usage(&self, agent_id: AgentId, mut usage: AgentUsageBucket) {
        let now = rho_agent_types::UnixMs::now().0;
        usage.bucket_start_ms = now / AGENT_USAGE_BUCKET_MS * AGENT_USAGE_BUCKET_MS;
        let mut pending = self.usage.lock().await;
        pending
            .entry((agent_id, usage.bucket_start_ms))
            .or_insert_with(|| AgentUsageBucket {
                bucket_start_ms: usage.bucket_start_ms,
                ..AgentUsageBucket::default()
            })
            .add(&usage);
    }

    pub async fn flush_agent_usage(&self, only: Option<AgentId>) {
        let drained = {
            let mut pending = self.usage.lock().await;
            let keys = pending
                .keys()
                .filter(|(agent_id, _)| only.is_none_or(|only| only == *agent_id))
                .copied()
                .collect::<Vec<_>>();
            keys.into_iter()
                .filter_map(|key| pending.remove(&key).map(|usage| (key.0, usage)))
                .collect::<Vec<_>>()
        };
        if drained.is_empty() {
            return;
        }
        let mut write = self.db.write().await;
        for (agent_id, usage) in &drained {
            if write.agent_head(*agent_id).is_some() {
                write.add_agent_usage(*agent_id, usage);
            }
        }
        write.commit();
    }

    pub fn inference(&self) -> &Accounts {
        &self.inference
    }

    pub async fn get(&self, agent_id: AgentId) -> Option<AgentClient> {
        let lock = self
            .load_locks
            .lock()
            .await
            .entry(agent_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _loading = lock.lock_owned().await;
        let agent = self.agents.lock().await.get(&agent_id).cloned();
        if agent.is_some() {
            self.touch(agent_id);
        }
        agent
    }

    /// The loaded agents with work in hand: responding, running tasks, or
    /// holding input. An agent that is not loaded has none.
    pub async fn working(&self) -> Vec<AgentId> {
        self.agents
            .lock()
            .await
            .iter()
            .filter(|(_, agent)| !agent.status_cell().borrow().settled())
            .map(|(agent_id, _)| *agent_id)
            .collect()
    }

    /// Every loaded agent's status now, and each status that changes from
    /// now on, for one GUI connection. Its statuses go when it drops them.
    pub async fn watch_statuses(&self) -> Arc<Statuses> {
        let statuses = Arc::new(Statuses::default());
        let agents = self.agents.lock().await;
        let mut watchers = self.statuses.lock().expect("poison");
        watchers.push(Arc::downgrade(&statuses));
        for (agent_id, agent) in agents.iter() {
            statuses.put(
                *agent_id,
                self.shown(*agent_id, &agent.status_cell().borrow()),
            );
        }
        statuses
    }

    /// An agent's status changed; every connection gets it as it shows.
    /// It is read under the connections' lock, so of two calls racing, the
    /// later never puts an older status.
    pub(crate) fn status_changed(
        self: &Arc<Self>,
        agent_id: AgentId,
        status: &tokio::sync::watch::Sender<AgentStatus>,
    ) {
        let mut watchers = self.statuses.lock().expect("poison");
        let status = status.borrow();
        let changed = {
            let mut held = self.doing.lock().expect("poison");
            let previous = held.get(&agent_id).copied();
            stamp(&mut held, agent_id, &status.runtime, UnixMs::now());
            let now = held[&agent_id];
            (previous != Some(now)).then_some(now)
        };
        if let Some(doing) = changed {
            self.thread_work_changed();
            self.observe_stop(agent_id, doing, &status.runtime);
            self.keep_at_work(agent_id);
        }
        let shown = self.shown(agent_id, &status);
        watchers.retain(|statuses| match statuses.upgrade() {
            Some(statuses) => {
                statuses.put(agent_id, shown.clone());
                true
            }
            None => false,
        });
    }

    /// Writes down whether `agent` has a turn in hand, as it does when the
    /// write lands: a write that lands late still writes what is so.
    fn keep_at_work(self: &Arc<Self>, agent: AgentId) {
        let pool = Arc::clone(self);
        tokio::spawn(async move {
            let mut write = pool.db.write().await;
            let since = pool
                .doing
                .lock()
                .expect("poison")
                .get(&agent)
                .filter(|doing| has_turn(doing.activity))
                .map(|doing| doing.since);
            if write.agent_head(agent).is_some() {
                write.set_at_work(agent, since);
                write.commit();
            }
        });
    }

    /// Ends as interrupted every turn a host that went down left in hand,
    /// as a crash leaves them: no agent the host took over from the one it
    /// re-executed has one, and so no work it lost goes on silently. Its
    /// thread says `interrupted` rather than a stop each, so the user hears
    /// of the restart once; a reply wakes the agent
    /// (`DECISION-a-restart-does-not-resume-by-itself`).
    pub async fn interrupt_lost_turns(self: &Arc<Self>) {
        let at_work = self.db.read().at_work();
        let taken_over: Vec<AgentId> = self.agents.lock().await.keys().copied().collect();
        let at = UnixMs::now();
        for (agent, _) in at_work {
            if taken_over.contains(&agent) {
                continue;
            }
            let workset = self.db.read().agent(agent).map(|head| head.workset);
            let mut write = self.db.write().await;
            if let Some(workset) = workset {
                let interrupted = Record {
                    at,
                    event: Event::Notice {
                        agent,
                        notice: crate::entry::Notice::Interrupted,
                    },
                };
                if let Err(error) = write.append(workset, &interrupted) {
                    eprintln!(
                        "rho-agent: note the lost turn of {}: {error:#}",
                        agent.encoded()
                    );
                    continue;
                }
            }
            write.set_at_work(agent, None);
            write.commit();
        }
        self.thread_work_changed();
    }

    /// A status as a connection is told it: its runtime occupancy. Its
    /// response in flight and its draft stay on the host.
    fn shown(&self, agent_id: AgentId, status: &AgentStatus) -> Shown {
        let since = self
            .doing
            .lock()
            .expect("poison")
            .get(&agent_id)
            .map_or_else(UnixMs::now, |doing| doing.since);
        let mut runtime = status.runtime.clone();
        runtime.may_change_runtime_kind =
            self.may_change_runtime_kind(agent_id, runtime.activity());
        Shown { runtime, since }
    }

    fn may_change_runtime_kind(&self, agent: AgentId, activity: rho_agent_types::Activity) -> bool {
        matches!(
            activity,
            rho_agent_types::Activity::Failed | rho_agent_types::Activity::Lost
        ) && self
            .db
            .read()
            .agent(agent)
            .is_some_and(|head| !head.native.woken)
    }

    fn touch(&self, agent_id: AgentId) {
        let mut recent = self.recent.lock().expect("poison");
        recent.retain(|id| *id != agent_id);
        recent.push_back(agent_id);
    }

    /// Drop the least recently used loaded agents past [`MAX_LOADED`],
    /// skipping any that is mid-turn or has input waiting. Dropping the last
    /// handle ends its loop.
    async fn trim(self: &Arc<Self>, limit: usize) {
        let candidates = self
            .recent
            .lock()
            .expect("poison")
            .iter()
            .copied()
            .collect::<Vec<_>>();
        for agent_id in candidates {
            if self.agents.lock().await.len() <= limit {
                break;
            }
            let pool = self.clone();
            // The task retains the per-ID lock through removal and drain even
            // if the caller that triggered trimming is cancelled.
            let _ = tokio::spawn(async move {
                let lock = pool
                    .load_locks
                    .lock()
                    .await
                    .entry(agent_id)
                    .or_insert_with(|| Arc::new(Mutex::new(())))
                    .clone();
                let _loading = lock.lock_owned().await;
                let agent = {
                    let agents = pool.agents.lock().await;
                    if agents.len() <= limit
                        || !agents
                            .get(&agent_id)
                            .is_some_and(|agent| agent.settled() && agent.pool_only())
                    {
                        return;
                    }
                    let candidate = agents.get(&agent_id).expect("checked above").clone();
                    drop(agents);
                    if candidate.retire().await.is_err() {
                        return;
                    }
                    let mut agents = pool.agents.lock().await;
                    let agent = agents
                        .remove(&agent_id)
                        .expect("per-agent ownership lock held");
                    pool.recent
                        .lock()
                        .expect("poison")
                        .retain(|id| *id != agent_id);
                    agent
                };
                agent.shutdown().await;
            })
            .await;
        }
    }

    /// A new workset, its first row, and its process running `code`.
    pub async fn create_workset(
        self: &Arc<Self>,
        kind: WorksetKind,
        code: String,
    ) -> anyhow::Result<(WorksetId, Evaluated)> {
        if let WorksetKind::Host { cwd } = &kind {
            check_host_directory(cwd)?;
        }
        // Every workset has a directory: its state lives there, and an
        // isolated one's `/src`.
        let workset = self.worksets.create().await?.id();
        let mut write = self.db.write().await;
        write.create_workset(workset, UnixMs::now(), kind, code.clone());
        write.commit();
        match self.run(workset, code).await {
            Ok(evaluated) => Ok((workset, evaluated)),
            Err(error) => {
                // Its code never ran: the workset is no one's.
                if let Err(also) = self.delete_workset(workset).await {
                    eprintln!("rho-agent: removing workset {workset} that never ran: {also:#}");
                }
                Err(error)
            }
        }
    }

    /// Run `code` in the workset namespace, logged first.
    pub async fn eval(
        self: &Arc<Self>,
        workset: WorksetId,
        code: String,
    ) -> anyhow::Result<Evaluated> {
        {
            let mut write = self.db.write().await;
            write.append(
                workset,
                &Record {
                    at: UnixMs::now(),
                    event: Event::Evaluated { code: code.clone() },
                },
            )?;
            write.commit();
        }
        self.run(workset, code).await
    }

    async fn run(self: &Arc<Self>, workset: WorksetId, code: String) -> anyhow::Result<Evaluated> {
        let slot = self.execution_slot(workset).await;
        let process = {
            let _admission = slot.admission.clone().read_owned().await;
            self.process(workset).await?
        };
        self.first_agent
            .lock()
            .expect("poison")
            .insert(workset, None);
        let result = process.eval(code).await;
        let agent = self
            .first_agent
            .lock()
            .expect("poison")
            .remove(&workset)
            .flatten();
        let (output, error) = match result {
            Ok(evaluated) => evaluated,
            Err(error) if agent.is_some() => (String::new(), Some(format!("{error:#}"))),
            Err(error) => return Err(error),
        };
        Ok(Evaluated {
            output,
            error,
            agent,
        })
    }

    /// A message from the user under `parent`, in its thread or as a
    /// tangent. The plain tags its words name go on the thread first; a
    /// label that binds a workspace or a swarm is refused, as only a start
    /// chooses those. A resend under the same `client_id` is
    /// the same message. A thread no agent would read, as its agents left
    /// or their workset is gone, and whose start runs no more, takes none:
    /// the user hears so rather than answer no one, and their card stays.
    pub async fn post_user(
        self: &Arc<Self>,
        client_id: u64,
        parent: MessageId,
        settles: Option<rho_agent_types::MessageVersion>,
        labels: Vec<rho_agent_types::LabelName>,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<MessageId> {
        let _gate = if labels.is_empty() {
            None
        } else {
            Some(self.starts.lock().await)
        };
        // A thread whose start or retry runs takes words for the agents
        // it starts, which read them as they join.
        let (resent, starting) = {
            let read = self.db.read();
            let thread = read.root_of(parent).unwrap_or(parent);
            (
                read.posted_by_client(client_id).is_some(),
                read.running_starts()
                    .iter()
                    .any(|start| start.thread == thread),
            )
        };
        let mut write = self.db.write().await;
        let at = UnixMs::now();
        // A thread has the workspace and the swarms its start gave it: a
        // reply only tags it (`chat.md`, a reply auto-tags plain tags).
        for label in &labels {
            if let Some(binding) = write.held_label(label)
                && binding != rho_agent_types::LabelBinding::Tag
            {
                anyhow::bail!(
                    "a reply only tags: :{label} binds a workspace or a swarm, \
                     which only a start takes"
                );
            }
        }
        if !labels.is_empty() {
            starts::add_labels(&mut write, at, parent, &labels)?;
        }
        // Dropped uncommitted, the write takes the labels back too.
        anyhow::ensure!(
            resent || starting || !write.readers_under(parent).is_empty(),
            NO_AGENT
        );
        let id = write.post_user_reply(
            at,
            Some(parent),
            rho_agent_types::ThreadReply { settles },
            content,
            client_id,
        )?;
        write.commit();
        self.wake_receivers(id, None);
        Ok(id)
    }

    /// The user's `text` to `agent`, posted under `parent` or as a new
    /// root. The agent joins the message's thread in the same transaction,
    /// so the message reaches it.
    pub async fn tell_agent(
        self: &Arc<Self>,
        agent: AgentId,
        parent: Option<MessageId>,
        text: String,
    ) -> anyhow::Result<MessageId> {
        // The thread is the parent, or a new root its own, as in
        // `MailRead::mail_thread`.
        anyhow::ensure!(
            self.db.read().agent(agent).is_some(),
            "no agent {}",
            agent.encoded()
        );
        let mut write = self.db.write().await;
        let at = UnixMs::now();
        let id = write.post_user_reply(
            at,
            parent,
            rho_agent_types::ThreadReply { settles: None },
            vec![ContentPart::Text { text }],
            uuid::Uuid::new_v4().as_u64_pair().0,
        )?;
        // The post reached the members it had; the agent joins after it,
        // so it is handed this message as well.
        write.join(at, parent.unwrap_or(id), agent)?;
        write.deliver(agent, id);
        write.commit();
        self.wake_receivers(id, None);
        if parent.is_none() {
            self.consider_naming(id);
        }
        Ok(id)
    }

    /// The user names a thread; empty takes the name back.
    pub async fn name_user(&self, thread: MessageId, name: String) -> anyhow::Result<()> {
        let mut write = self.db.write().await;
        write.name(UnixMs::now(), thread, name)?;
        write.commit();
        Ok(())
    }

    /// A thread's canvas as the store holds it now (`chat.Canvas`).
    pub fn canvas(&self, thread: MessageId) -> Option<rho_chat::protocol::CanvasSource> {
        let canvas = self.db.read().canvas(thread)?;
        Some(rho_chat::protocol::CanvasSource {
            agent: canvas.agent,
            version: canvas.version,
            source: canvas.source,
        })
    }

    /// Start the process of every workset with an agent that receives
    /// `message`, but `except`, so its policy can deliver it.
    fn wake_receivers(self: &Arc<Self>, message: MessageId, except: Option<WorksetId>) {
        let read = self.db.read();
        let Some(message) = read.message(message) else {
            return;
        };
        let mut worksets: Vec<WorksetId> = read
            .recipients_of(&message)
            .into_iter()
            .filter_map(|agent| read.agent(agent).map(|head| head.workset))
            .filter(|workset| Some(*workset) != except)
            .collect();
        drop(read);
        worksets.sort();
        worksets.dedup();
        for workset in worksets {
            self.wake_workset(workset);
        }
    }

    /// End the work of this agent and of every agent it spawned, theirs
    /// too, without stopping a workset or posting mail. Its thread says
    /// `stopped by you`, across restarts, until it works again. A spawned
    /// agent already archived stays as it is.
    pub async fn stop_agent(self: &Arc<Self>, agent: AgentId) -> anyhow::Result<()> {
        let spawned = {
            let read = self.db.read();
            anyhow::ensure!(read.agent(agent).is_some(), "no agent {}", agent.encoded());
            spawned_by(&read.agents(), agent)
        };
        self.stop_one(agent).await?;
        for agent in spawned {
            self.stop_one(agent).await?;
        }
        self.thread_work_changed();
        Ok(())
    }

    async fn stop_one(self: &Arc<Self>, agent: AgentId) -> anyhow::Result<()> {
        let lock = self
            .load_locks
            .lock()
            .await
            .entry(agent)
            .or_default()
            .clone();
        let _ownership = lock.lock().await;
        let workset = self.workset_of(agent)?;
        let removed = { self.agents.lock().await.remove(&agent) };
        if let Some(client) = removed {
            client.shutdown().await;
        }
        let at = UnixMs::now();
        let mut write = self.db.write().await;
        write.append(
            workset,
            &Record {
                at,
                event: Event::Notice {
                    agent,
                    notice: crate::entry::Notice::StoppedByUser,
                },
            },
        )?;
        write.commit();
        let (status, _) = tokio::sync::watch::channel(AgentStatus {
            runtime: RuntimeState {
                archived: true,
                ..RuntimeState::default()
            },
            ..AgentStatus::default()
        });
        self.status_changed(agent, &status);
        Ok(())
    }

    /// The Claude account was switched: each loaded Claude agent whose
    /// turn failed tries it again on the new account now, rather than at
    /// the user's next message. A running agent needs no word: it moves to
    /// the new account at its next request.
    pub async fn claude_account_switched(&self) {
        let loaded: Vec<(AgentId, AgentClient)> = self
            .agents
            .lock()
            .await
            .iter()
            .map(|(agent, client)| (*agent, client.clone()))
            .collect();
        for (agent, client) in loaded {
            let claude = self
                .db
                .read()
                .agent(agent)
                .is_some_and(|head| matches!(head.spec.runtime, Runtime::Claude { .. }));
            let failed = matches!(
                client.status().runtime.inference,
                InferenceState::Failed { .. }
            );
            if claude
                && failed
                && let Err(error) = client.control(Control::Retry).await
            {
                eprintln!(
                    "rho-agent: retrying {} on the new Claude account: {error:#}",
                    agent.encoded()
                );
            }
        }
    }

    /// Rewind the visible turn, returning the headlines marked taken back.
    pub async fn rewind_agent(
        self: &Arc<Self>,
        agent: AgentId,
        back: rho_agent_types::Rewind,
    ) -> anyhow::Result<Vec<String>> {
        let (_, client, _) = self.load(agent).await?;
        let before = self.db.read().mail_head();
        client.control(Control::Rewind(back)).await?;
        let read = self.db.read();
        Ok(read
            .mail_since(before, usize::MAX)
            .into_iter()
            .filter_map(|row| match row.event {
                rho_agent_types::ChatEvent::TakenBack {
                    message, author, ..
                } if author == agent => read.message(message).map(|mail| mail.headline()),
                _ => None,
            })
            .collect())
    }

    /// Cut off an agent's turn, if it is loaded; one that is not has none.
    /// Once it logs the cancel, its thread says `cancelled` until it works
    /// again.
    pub async fn cancel(&self, agent: AgentId) -> anyhow::Result<bool> {
        let Some(client) = self.get(agent).await else {
            return Ok(false);
        };
        let asking = matches!(
            client.status().runtime.inference,
            InferenceState::Responding | InferenceState::Retrying { .. }
        );
        if asking {
            client.control(Control::Cancel).await?;
        }
        Ok(asking)
    }

    /// Stop each workset's process and erase it: its log, heads, usage,
    /// Claude sessions and directory. Chat stays. Every workset is checked
    /// first, so none is deleted when one is missing.
    pub async fn delete_worksets(self: &Arc<Self>, ids: Vec<WorksetId>) -> anyhow::Result<()> {
        let pool = self.clone();
        // Deletion completes even if the requesting connection goes away.
        tokio::spawn(async move {
            {
                let read = pool.db.read();
                for &id in &ids {
                    anyhow::ensure!(
                        read.workset(id).is_some(),
                        "workset {id} does not exist; none was deleted"
                    );
                }
            }
            for workset in ids {
                pool.delete_workset(workset).await?;
            }
            Ok(())
        })
        .await?
    }

    async fn delete_workset(self: &Arc<Self>, workset: WorksetId) -> anyhow::Result<()> {
        let slot = self.execution_slot(workset).await;
        let _admission = slot.admission.clone().write_owned().await;
        let agents = self
            .db
            .read()
            .workset(workset)
            .map(|head| head.agents)
            .unwrap_or_default();
        let mut locks = Vec::new();
        for &agent in &agents {
            let lock = self
                .load_locks
                .lock()
                .await
                .entry(agent)
                .or_default()
                .clone();
            locks.push(lock.lock_owned().await);
        }
        for &agent in &agents {
            let client = self.agents.lock().await.remove(&agent);
            if let Some(client) = client {
                client.shutdown().await;
            }
        }
        if let Some(process) = slot.process.lock().await.take() {
            process.shutdown().await;
        }
        // Every Claude session the agents ever had, from their specs.
        let sessions = self
            .db
            .read()
            .workset_rows(workset, rho_agent_types::Wpos::ZERO, usize::MAX)
            .into_iter()
            .filter_map(|(_, record)| match record.event {
                Event::AgentCreated { spec, .. } | Event::AgentChanged { spec, .. } => {
                    match spec.runtime {
                        Runtime::Claude { session_id, .. } => Some(session_id),
                        Runtime::Native { .. } => None,
                    }
                }
                _ => None,
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        rho_claude::delete_session_files(&self.claude, &sessions)
            .await
            .context("Claude session cleanup failed; the workset is kept for a retry")?;
        for &agent in &agents {
            self.flush_agent_usage(Some(agent)).await;
        }
        {
            let mut write = self.db.write().await;
            // An agent that is gone accepts no one.
            for &agent in &agents {
                write.gccp_forget(agent);
            }
            write.delete_workset(workset);
            for &agent in &agents {
                write.delete_agent_usage(agent);
            }
            write.commit();
        }
        self.doing
            .lock()
            .expect("poison")
            .retain(|agent, _| !agents.contains(agent));
        self.thread_work_changed();
        self.recent
            .lock()
            .expect("poison")
            .retain(|id| !agents.contains(id));
        self.usage
            .lock()
            .await
            .retain(|(id, _), _| !agents.contains(id));
        for watcher in self
            .statuses
            .lock()
            .expect("poison")
            .iter()
            .filter_map(|weak| weak.upgrade())
        {
            watcher
                .unsent
                .lock()
                .expect("poison")
                .retain(|id, _| !agents.contains(id));
        }
        self.processes.lock().await.remove(&workset);
        self.worksets.delete(workset).await?;
        Ok(())
    }

    /// What answers a workset's `_rho` calls.
    fn python_handler(self: &Arc<Self>, workset: WorksetId) -> crate::host::process::PythonHandler {
        let pool = Arc::downgrade(self);
        Arc::new(move |request| {
            let pool = pool.clone();
            Box::pin(async move {
                let Some(pool) = pool.upgrade() else {
                    return PyReply::Error("the agent host is shutting down".into());
                };
                pool.python(workset, request)
                    .await
                    .unwrap_or_else(|error| PyReply::Error(format!("{error:#}")))
            })
        })
    }

    /// The agent, if it belongs to `workset`: a workset acts on its own
    /// agents only.
    fn own_agent(&self, workset: WorksetId, agent: AgentId) -> anyhow::Result<AgentSpec> {
        let head = self
            .db
            .read()
            .agent(agent)
            .filter(|head| head.workset == workset)
            .with_context(|| format!("no agent {} in this workset", agent.encoded()))?;
        Ok(head.spec)
    }

    async fn python(
        self: &Arc<Self>,
        workset: WorksetId,
        request: PyRequest,
    ) -> anyhow::Result<PyReply> {
        Ok(match request {
            PyRequest::CreateAgent(spec) => {
                let mut write = self.db.write().await;
                let agent = write.alloc_agent_id();
                let at = UnixMs::now();
                // An agent started from a message is in its thread from
                // its first moment: no word the user writes meanwhile is
                // lost to it (`SPEC-thread-start`).
                let origin = spec
                    .props
                    .get("origin")
                    .filter(|origin| origin.starts_with("chat:"))
                    .map(|origin| origin_message(origin))
                    .transpose()?;
                write.append(
                    workset,
                    &Record {
                        at,
                        event: Event::AgentCreated { agent, spec },
                    },
                )?;
                if let Some(origin) = origin {
                    // Read under the write, so the thread is the one now.
                    let read = self.db.read();
                    let mail = read
                        .message(origin)
                        .with_context(|| format!("no message {} for origin", origin.0.0))?;
                    write.join_from(at, read.mail_thread(&mail), origin, agent)?;
                }
                write.commit();
                if let Some(first) = self.first_agent.lock().expect("poison").get_mut(&workset)
                    && first.is_none()
                {
                    *first = Some(agent);
                }
                PyReply::Agent(agent)
            }
            PyRequest::SetWorksetProps(props) => {
                let mut write = self.db.write().await;
                write.append(
                    workset,
                    &Record {
                        at: UnixMs::now(),
                        event: Event::WorksetPropsSet { props },
                    },
                )?;
                write.commit();
                PyReply::Done
            }
            PyRequest::Agents => {
                let read = self.db.read();
                let agents = read
                    .workset(workset)
                    .context("workset was deleted")?
                    .agents
                    .into_iter()
                    .filter_map(|agent| read.agent(agent).map(|head| (agent, head.spec)))
                    .collect();
                PyReply::Agents(agents)
            }
            PyRequest::SetSpec { agent, spec } => {
                let lock = self
                    .load_locks
                    .lock()
                    .await
                    .entry(agent)
                    .or_default()
                    .clone();
                let _loading = lock.lock().await;
                let head = self
                    .db
                    .read()
                    .agent(agent)
                    .filter(|head| head.workset == workset)
                    .with_context(|| format!("no agent {} in this workset", agent.encoded()))?;
                let changes_kind = std::mem::discriminant(&head.spec.runtime)
                    != std::mem::discriminant(&spec.runtime);
                if changes_kind {
                    let activity = self
                        .doing
                        .lock()
                        .expect("poison")
                        .get(&agent)
                        .map(|doing| doing.activity);
                    anyhow::ensure!(
                        activity
                            .is_some_and(|activity| self.may_change_runtime_kind(agent, activity))
                            || (head.startup_failure.is_some() && !head.native.woken),
                        "only a stopped agent that has never sent a request can change runtime kind"
                    );
                    // Native and Claude have different loops. Stop the old
                    // one before writing the new spec; policy will redeliver
                    // the still-undelivered mail to the new loop.
                    let client = self.agents.lock().await.remove(&agent);
                    if let Some(client) = client {
                        client.shutdown().await;
                    }
                }
                {
                    let mut write = self.db.write().await;
                    write.append(
                        workset,
                        &Record {
                            at: UnixMs::now(),
                            event: Event::AgentChanged { agent, spec },
                        },
                    )?;
                    write.commit();
                }
                if let Some(client) = self.agents.lock().await.get(&agent)
                    && let Some(head) = self.db.read().agent(agent)
                {
                    client.named(head);
                }
                PyReply::Done
            }
            PyRequest::Control { agent, control } => {
                self.own_agent(workset, agent)?;
                let (_, client, _) = self.load(agent).await?;
                client.control(control).await?;
                PyReply::Done
            }
            PyRequest::Delivered(agent) => {
                self.own_agent(workset, agent)?;
                PyReply::Seq(
                    self.db
                        .read()
                        .agent(agent)
                        .context("agent was deleted")?
                        .delivered,
                )
            }
            PyRequest::SendChat {
                sender,
                thread,
                mut content,
                kind,
            } => {
                super::images::prepare_content(&mut content).await?;
                let id = match kind {
                    ChatKind::Message => {
                        self.send_chat_message(workset, sender, thread, content)
                            .await?
                    }
                    ChatKind::Flash => self.send_flash(workset, sender, thread, content).await?,
                };
                PyReply::Seq(id.0)
            }
            PyRequest::MessageAgent {
                sender,
                to,
                content,
            } => PyReply::Seq(self.message_agent(workset, sender, to, content).await?.0),
            PyRequest::StartThread {
                sender,
                labels,
                mut content,
            } => {
                super::images::prepare_content(&mut content).await?;
                let thread = self
                    .agent_start_thread(workset, sender, labels, content)
                    .await?;
                PyReply::Seq(thread.0)
            }
            PyRequest::Edit {
                agent,
                message,
                mut content,
            } => {
                self.own_agent(workset, agent)?;
                super::images::prepare_content(&mut content).await?;
                self.revise_agent_words(
                    self.db.write().await,
                    workset,
                    UnixMs::now(),
                    agent,
                    message,
                    content,
                )?;
                PyReply::Done
            }
            PyRequest::Delete { agent, message } => {
                self.own_agent(workset, agent)?;
                let mut write = self.db.write().await;
                write.delete(UnixMs::now(), agent, message)?;
                write.commit();
                PyReply::Done
            }
            PyRequest::Search {
                query,
                label,
                limit,
            } => PyReply::Search(self.db.read().search_mail(
                &query,
                label.as_ref(),
                limit.min(100) as usize,
            )?),
            PyRequest::Message(id) => {
                PyReply::Messages(self.db.read().message(id).into_iter().collect())
            }
            PyRequest::Read { thread, last } => {
                let read = self.db.read();
                if let Some(thread) = thread {
                    anyhow::ensure!(read.message(thread).is_some(), "no message {}", thread.0.0);
                }
                PyReply::Messages(read.thread_messages(thread, last as usize))
            }
            PyRequest::Join { thread, agent } => {
                self.own_agent(workset, agent)?;
                let mut write = self.db.write().await;
                write.join(UnixMs::now(), thread, agent)?;
                write.commit();
                PyReply::Done
            }
            PyRequest::Leave { thread, agent } => {
                self.own_agent(workset, agent)?;
                let mut write = self.db.write().await;
                write.leave(UnixMs::now(), thread, agent)?;
                write.commit();
                PyReply::Done
            }
            PyRequest::Reparent {
                agent,
                message,
                parent,
            } => {
                self.own_agent(workset, agent)?;
                let mut write = self.db.write().await;
                write.reparent(UnixMs::now(), message, parent)?;
                write.commit();
                PyReply::Done
            }
            PyRequest::Name {
                agent,
                thread,
                name,
            } => {
                self.own_agent(workset, agent)?;
                let mut write = self.db.write().await;
                write.name(UnixMs::now(), thread, name)?;
                write.commit();
                PyReply::Done
            }
            PyRequest::Canvas {
                agent,
                thread,
                source,
            } => {
                self.own_agent(workset, agent)?;
                let mut write = self.db.write().await;
                write.set_canvas(UnixMs::now(), thread, source.map(|source| (agent, source)))?;
                write.commit();
                PyReply::Done
            }
            PyRequest::Thread(thread) => PyReply::Thread(self.db.read().thread(thread)),
            PyRequest::Inbox { agent, after } => {
                self.own_agent(workset, agent)?;
                PyReply::Messages(self.inbox(agent, after).await)
            }
            PyRequest::Clone { url, dest, rev } => {
                let kind = self
                    .db
                    .read()
                    .workset(workset)
                    .context("workset was deleted")?
                    .kind;
                anyhow::ensure!(
                    kind == WorksetKind::Isolated,
                    "clone works in an isolated workset only"
                );
                let name = dest
                    .strip_prefix(rho_fs_view::MOUNT_ROOT)
                    .ok()
                    .filter(|name| name.components().count() == 1)
                    .with_context(|| {
                        format!(
                            "clone into a directory directly in {}",
                            rho_fs_view::MOUNT_ROOT
                        )
                    })?
                    .to_string();
                let directory = self.worksets.open_workset(workset).await?;
                let checkout = directory.clone_repo(&url, Some(&name)).await?;
                directory.checkout(&checkout, &rev).await?;
                PyReply::Done
            }
            PyRequest::Models => PyReply::Models(models()),
            PyRequest::ResolveAgent(prefix) => PyReply::Agent(self.resolve_agent(&prefix)?),
            PyRequest::AgentHandle(agent) => {
                PyReply::Handle(self.db.read().agent(agent).map(|head| {
                    let role = match head.spec.props.get("preset").map(String::as_str) {
                        Some("advisor") => "adv",
                        _ => "eng",
                    };
                    format!("{role}-{}", agent.encoded())
                }))
            }
            PyRequest::ExternalAddress(agent) => {
                self.own_agent(workset, agent)?;
                PyReply::Text(self.external_address(agent)?.to_string())
            }
            PyRequest::ExternalAccept { agent, peer, name } => {
                self.own_agent(workset, agent)?;
                self.external_accept(agent, &peer, &name).await?;
                PyReply::Done
            }
            PyRequest::ExternalSend { agent, peer, body } => {
                self.own_agent(workset, agent)?;
                PyReply::Text(self.external_send(agent, &peer, body).await?)
            }
            PyRequest::ExternalContacts(agent) => {
                self.own_agent(workset, agent)?;
                let mut contacts = self.gccp_contacts();
                contacts.retain(|contact| contact.agent == agent);
                PyReply::ExternalContacts(contacts)
            }
        })
    }

    /// What `agent` receives after `after`, waiting up to [`INBOX_WAIT`]
    /// for some.
    async fn inbox(&self, agent: AgentId, after: ChatSeq) -> Vec<Message> {
        let mut feed = crate::store::feed(&self.db);
        let deadline = tokio::time::sleep(INBOX_WAIT);
        tokio::pin!(deadline);
        let mut handing = self.handing.subscribe();
        let handing = handing.wait_for(|handing| *handing);
        tokio::pin!(handing);
        loop {
            let messages = self.db.read().inbox(agent, after);
            if !messages.is_empty() {
                return messages;
            }
            loop {
                tokio::select! {
                    appended = feed.recv() => match appended {
                        Ok(crate::store::Appended::Mail(_) | crate::store::Appended::Peer(_))
                        | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return Vec::new(),
                    },
                    () = &mut deadline => return Vec::new(),
                    _ = &mut handing => return Vec::new(),
                }
            }
        }
    }

    /// Loads a persisted agent if it is not already running. The returned
    /// bool is true when this call started it.
    pub fn load(
        self: &Arc<Self>,
        agent_id: AgentId,
    ) -> futures::future::BoxFuture<'_, anyhow::Result<(AgentId, AgentClient, bool)>> {
        let pool = self.clone();
        Box::pin(async move {
            tokio::spawn(async move {
                let workset = pool.workset_of(agent_id)?;
                let slot = pool.execution_slot(workset).await;
                let admission = slot.admission.clone().read_owned().await;
                let lock = pool
                    .load_locks
                    .lock()
                    .await
                    .entry(agent_id)
                    .or_insert_with(|| Arc::new(Mutex::new(())))
                    .clone();
                let loading = lock.lock_owned().await;
                anyhow::ensure!(
                    pool.db.read().agent(agent_id).is_some(),
                    "agent was deleted or does not exist"
                );
                let existing = pool.agents.lock().await.get(&agent_id).cloned();
                if let Some(agent) = existing {
                    if !agent.stopping() {
                        pool.touch(agent_id);
                        return Ok((agent_id, agent, false));
                    }
                    agent.shutdown().await;
                    pool.agents.lock().await.remove(&agent_id);
                }
                let agent = AgentClient::start(&pool, agent_id).await?;
                {
                    let mut agents = pool.agents.lock().await;
                    agents.insert(agent_id, agent.clone());
                    pool.touch(agent_id);
                    pool.status_changed(agent_id, agent.status_cell());
                }
                drop(loading);
                drop(admission);
                pool.trim(MAX_LOADED).await;
                Ok((agent_id, agent, true))
            })
            .await?
        })
    }
}

/// Where a workset's process and its agents work: an isolated workset's
/// `/src`, or a host workset's own directory.
pub fn workset_root(kind: &WorksetKind) -> camino::Utf8PathBuf {
    match kind {
        WorksetKind::Isolated => camino::Utf8PathBuf::from(rho_fs_view::MOUNT_ROOT),
        WorksetKind::Host { cwd } => cwd.clone(),
    }
}

/// The runtimes an agent can be given. Every account's models are listed;
/// a request on one the host cannot reach fails when it is made.
fn models() -> Vec<Runtime> {
    use crate::inference::config::{InferenceModel, InferenceProfile};
    let native = [
        InferenceModel::Sol,
        InferenceModel::Terra,
        InferenceModel::Astra,
        InferenceModel::Hydrogen,
        InferenceModel::Neon,
    ]
    .map(|model| Runtime::Native {
        model,
        profile: InferenceProfile::default(),
        cache_key: crate::inference::PromptCacheKey::generate(),
    });
    let claude = [
        rho_claude::Model::Fable,
        rho_claude::Model::Opus,
        rho_claude::Model::Sonnet,
        rho_claude::Model::Haiku,
    ]
    .map(|model| Runtime::Claude {
        model,
        effort: rho_claude::Effort::High,
        session_id: uuid::Uuid::nil(),
    });
    native.into_iter().chain(claude).collect()
}

#[cfg(test)]
mod tests {
    use rho_agent_types::AgentIdDomain;

    use super::*;

    /// An agent's age counts from when it started what it does now: a
    /// status that changes something else keeps it; one that changes what
    /// it does starts it again. A retry streak counts from its first
    /// failure, across the attempts that show as working between.
    #[test]
    fn an_agent_is_doing_what_it_does_since_it_started() {
        let agent = AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let other = AgentId::from_counter(2, &AgentIdDomain(0)).unwrap();
        let working = RuntimeState {
            inference: InferenceState::Responding,
            ..RuntimeState::default()
        };
        let retrying = |at: u64| RuntimeState {
            inference: InferenceState::Retrying {
                at: UnixMs(at),
                error: "503".into(),
                since: UnixMs(5),
            },
            ..RuntimeState::default()
        };
        let failed = |since: Option<u64>| RuntimeState {
            inference: InferenceState::Failed {
                error: "400".into(),
                since: since.map(UnixMs),
            },
            ..RuntimeState::default()
        };
        let mut doing = HashMap::new();
        assert_eq!(stamp(&mut doing, agent, &working, UnixMs(1)), UnixMs(1));
        assert_eq!(
            stamp(&mut doing, agent, &working, UnixMs(3)),
            UnixMs(1),
            "still working"
        );
        assert_eq!(
            stamp(&mut doing, agent, &retrying(12), UnixMs(10)),
            UnixMs(5)
        );
        assert_eq!(
            stamp(&mut doing, agent, &working, UnixMs(12)),
            UnixMs(12),
            "an attempt is working, from when it began"
        );
        assert_eq!(
            stamp(&mut doing, agent, &retrying(30), UnixMs(20)),
            UnixMs(5),
            "the streak runs on from its first failure"
        );
        assert_eq!(stamp(&mut doing, other, &working, UnixMs(25)), UnixMs(25));
        assert_eq!(
            stamp(&mut doing, agent, &failed(None), UnixMs(40)),
            UnixMs(40),
            "a runtime that says no time failed when the host heard it"
        );
        assert_eq!(
            stamp(&mut doing, agent, &working, UnixMs(50)),
            UnixMs(50),
            "a failure ends; what follows starts anew"
        );
        assert_eq!(
            stamp(&mut doing, agent, &failed(Some(55)), UnixMs(60)),
            UnixMs(55),
            "it failed when its runtime says"
        );
        assert_eq!(
            stamp(&mut doing, agent, &failed(Some(70)), UnixMs(75)),
            UnixMs(70),
            "a retry failed again, though the host never heard it work"
        );
        assert_eq!(
            stamp(&mut doing, agent, &failed(Some(70)), UnixMs(90)),
            UnixMs(70),
            "the same failure, heard again"
        );
    }

    pub(super) async fn open_pool(dir: &std::path::Path, db: RhoDb) -> Arc<AgentPool> {
        let worksets = Worksets::open(
            dir.join("state"),
            rho_fs_view::UserEnvironment::new(Vec::new()),
            Default::default(),
            rho_fs_view::StoreService::None,
        )
        .await
        .unwrap();
        AgentPool::new(
            db,
            crate::inference::testing::accounts(),
            worksets,
            rho_claude::accounts::ClaudePaths::at(
                camino::Utf8PathBuf::from_path_buf(dir.join("claude")).unwrap(),
            ),
            None,
        )
        .await
    }

    fn spec(props: &[(&str, String)]) -> AgentSpec {
        AgentSpec {
            runtime: Runtime::Native {
                model: crate::inference::config::InferenceModel::Sol,
                profile: crate::inference::config::InferenceProfile::default(),
                cache_key: crate::inference::PromptCacheKey::generate(),
            },
            props: props
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
        }
    }

    fn create(write: &mut rho_db::WriteTxn, workset: WorksetId, agent: AgentId, spec: AgentSpec) {
        write
            .append(
                workset,
                &Record {
                    at: UnixMs(2),
                    event: Event::AgentCreated { agent, spec },
                },
            )
            .unwrap();
    }

    pub(super) fn user_words(text: &str) -> crate::store::NewMessage {
        crate::store::NewMessage {
            from: rho_agent_types::Address::User,
            voice: rho_agent_types::Voice::Message,
            content: vec![ContentPart::Text { text: text.into() }],
        }
    }

    /// `stop agent` stops the agents its agent spawned and theirs, as a
    /// child, an advisor or an engineer it started, but not one that
    /// archived itself, nor another's; the thread says `stopped by you` to
    /// a host that restarts, until the agent works again.
    #[tokio::test]
    async fn stopping_an_agent_stops_what_it_spawned_and_a_restart_still_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let db = RhoDb::open(dir.path().join("db"));
        let pool = open_pool(dir.path(), db.clone()).await;
        let agent = |n| AgentId::from_counter(n, &AgentIdDomain(7)).unwrap();
        let (lead, child, grandchild, started, done, other) =
            (agent(1), agent(2), agent(3), agent(4), agent(5), agent(6));
        let (home, elsewhere) = (WorksetId([1; 6]), WorksetId([2; 6]));
        let mut write = db.write().await;
        let thread = write
            .post(UnixMs(1), None, user_words("fix it"), None)
            .unwrap();
        let origin = format!("chat:{}", thread.0.0);
        write.create_workset(home, UnixMs(1), WorksetKind::Isolated, String::new());
        write.create_workset(elsewhere, UnixMs(1), WorksetKind::Isolated, String::new());
        create(&mut write, home, lead, spec(&[("origin", origin.clone())]));
        create(
            &mut write,
            home,
            child,
            spec(&[("parent", format!("eng-{}", lead.encoded()))]),
        );
        create(
            &mut write,
            home,
            grandchild,
            spec(&[("parent", child.encoded())]),
        );
        create(
            &mut write,
            elsewhere,
            started,
            spec(&[("started_by", lead.encoded())]),
        );
        create(&mut write, home, done, spec(&[("parent", lead.encoded())]));
        write
            .append(
                home,
                &Record {
                    at: UnixMs(3),
                    event: Event::Notice {
                        agent: done,
                        notice: crate::entry::Notice::Archived,
                    },
                },
            )
            .unwrap();
        create(&mut write, home, other, spec(&[("origin", origin)]));
        write.commit();

        let spawned = spawned_by(&db.read().agents(), lead);
        assert_eq!(spawned.len(), 3, "{spawned:?}");
        assert!(spawned[..2].contains(&child) && spawned[..2].contains(&started));
        assert_eq!(spawned[2], grandchild, "nearest first");
        pool.stop_agent(lead).await.unwrap();
        let ended = |agent| db.read().agent(agent).unwrap().last_turn?.ended;
        for stopped in [lead, child, grandchild, started] {
            assert_eq!(ended(stopped), Some(crate::store::TurnEnd::Stopped));
            assert!(db.read().agent(stopped).unwrap().native.archived);
        }
        assert_eq!(ended(done), None, "it had ended itself");
        assert_eq!(ended(other), None);
        assert_eq!(
            pool.thread_work().await,
            [(thread, rho_agent_types::ThreadWork::StoppedByYou)]
        );

        // A host that restarts reads it from the agents' logs.
        drop(pool);
        let restarted = open_pool(dir.path(), db.clone()).await;
        assert_eq!(
            restarted.thread_work().await,
            [(thread, rho_agent_types::ThreadWork::StoppedByYou)]
        );
    }

    /// A reply reaches the thread's agents; with none left, as they left or
    /// their workset is gone, the host refuses it, labels and all, unless a
    /// start still runs there to read it. A resend of one it took is the
    /// same message.
    #[tokio::test]
    async fn a_reply_to_a_thread_no_agent_reads_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let db = RhoDb::open(dir.path().join("db"));
        let pool = open_pool(dir.path(), db.clone()).await;
        let agent = AgentId::from_counter(1, &AgentIdDomain(7)).unwrap();
        let workset = WorksetId([1; 6]);
        let tag = rho_agent_types::LabelName::parse("later").unwrap();
        let words = || {
            vec![ContentPart::Text {
                text: "and?".into(),
            }]
        };
        let mut write = db.write().await;
        let thread = write
            .post(UnixMs(1), None, user_words("fix it"), None)
            .unwrap();
        write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
        create(&mut write, workset, agent, spec(&[]));
        write.commit();

        let error = pool
            .post_user(1, thread, None, vec![tag.clone()], words())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), NO_AGENT);
        assert!(
            db.read().thread_labels(thread).is_empty(),
            "nothing is kept"
        );

        let mut write = db.write().await;
        write.join(UnixMs(2), thread, agent).unwrap();
        write.commit();
        let taken = pool
            .post_user(2, thread, None, Vec::new(), words())
            .await
            .unwrap();

        let mut write = db.write().await;
        assert!(write.delete_workset(workset));
        write.commit();
        assert_eq!(
            pool.post_user(3, thread, None, Vec::new(), words())
                .await
                .unwrap_err()
                .to_string(),
            NO_AGENT
        );
        assert_eq!(
            pool.post_user(2, thread, None, Vec::new(), words())
                .await
                .unwrap(),
            taken,
            "a resend is the message it took"
        );

        // A start that runs still takes replies for the agent it starts,
        // and so does a retry that runs after the start was refused; once
        // done, with no agent there, nothing does.
        use crate::store::{LabelWrite as _, RunningStart};
        let mut write = db.write().await;
        let starting = write.post(UnixMs(4), None, user_words("go"), None).unwrap();
        write.record_start(starting, &Default::default());
        write.begin_start(&RunningStart {
            thread: starting,
            attempt: starting,
            host_label: "lab".into(),
        });
        write.commit();
        pool.post_user(4, starting, None, Vec::new(), words())
            .await
            .unwrap();
        let mut write = db.write().await;
        write.complete_start(starting);
        let retry = write
            .post(UnixMs(5), Some(starting), user_words("retry"), None)
            .unwrap();
        write.begin_start(&RunningStart {
            thread: starting,
            attempt: retry,
            host_label: "lab".into(),
        });
        write.commit();
        pool.post_user(5, starting, None, Vec::new(), words())
            .await
            .unwrap();
        let mut write = db.write().await;
        write.complete_start(retry);
        write.commit();
        assert_eq!(
            pool.post_user(6, starting, None, Vec::new(), words())
                .await
                .unwrap_err()
                .to_string(),
            NO_AGENT
        );
    }

    /// A reply tags its thread with plain tags, a new name among them, but
    /// never gives it a workspace or a swarm: only a start does.
    #[tokio::test]
    async fn a_reply_only_tags() {
        use rho_agent_types::{LabelBinding, LabelName};

        let dir = tempfile::tempdir().unwrap();
        let db = RhoDb::open(dir.path().join("db"));
        let pool = open_pool(dir.path(), db.clone()).await;
        let agent = AgentId::from_counter(1, &AgentIdDomain(7)).unwrap();
        let workset = WorksetId([1; 6]);
        let name = |name| LabelName::parse(name).unwrap();
        let mut write = db.write().await;
        let thread = write
            .post(UnixMs(1), None, user_words("fix it"), None)
            .unwrap();
        write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
        create(&mut write, workset, agent, spec(&[]));
        write.join(UnixMs(2), thread, agent).unwrap();
        write.set_label(UnixMs(2), &name("flaky"), Some(LabelBinding::Tag));
        write.set_label(
            UnixMs(2),
            &name("tide"),
            Some(LabelBinding::Repo("git@github.com:org/tide.git".into())),
        );
        write.set_label(
            UnixMs(2),
            &name("src"),
            Some(LabelBinding::Dir("~/src".into())),
        );
        write.set_label(
            UnixMs(2),
            &name("roboman"),
            Some(LabelBinding::Swarm(agent)),
        );
        write.commit();
        let words = || {
            vec![ContentPart::Text {
                text: "and?".into(),
            }]
        };
        pool.post_user(
            1,
            thread,
            None,
            vec![name("flaky"), name("urgent")],
            words(),
        )
        .await
        .unwrap();
        assert_eq!(
            db.read().thread_labels(thread),
            [name("flaky"), name("urgent")]
        );
        for (client_id, bound) in [(2, "tide"), (3, "src"), (4, "roboman")] {
            assert!(
                pool.post_user(
                    client_id,
                    thread,
                    None,
                    vec![name("chores"), name(bound)],
                    words()
                )
                .await
                .is_err(),
                "{bound}"
            );
        }
        assert_eq!(
            db.read().thread_labels(thread),
            [name("flaky"), name("urgent")],
            "a refused reply tags nothing"
        );
    }

    /// A turn the host lost going down leaves the thread the agent works
    /// in `interrupted`, with no stop in it, until the agent takes a turn
    /// again; a turn an agent taken over still has goes on, and an agent
    /// with none says nothing.
    #[tokio::test]
    async fn a_turn_the_host_lost_leaves_its_thread_interrupted() {
        use rho_agent_types::{Address, ThreadWork};

        let dir = tempfile::tempdir().unwrap();
        let db = RhoDb::open(dir.path().join("db"));
        let agent = |n| AgentId::from_counter(n, &AgentIdDomain(7)).unwrap();
        let (lost, idle) = (agent(1), agent(2));
        let workset = WorksetId([1; 6]);
        drop(open_pool(dir.path(), db.clone()).await);
        let mut write = db.write().await;
        let thread = write
            .post(UnixMs(1), None, user_words("fix it"), None)
            .unwrap();
        let other = write
            .post(UnixMs(1), None, user_words("and this"), None)
            .unwrap();
        write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
        // The lost one was started from the first thread, and works in
        // the second now: its loss is said where it works.
        create(
            &mut write,
            workset,
            lost,
            spec(&[("origin", origin_prop(thread))]),
        );
        create(
            &mut write,
            workset,
            idle,
            spec(&[("origin", origin_prop(thread))]),
        );
        write.join(UnixMs(2), other, lost).unwrap();
        let carried = write
            .post(UnixMs(3), Some(other), user_words("go"), None)
            .unwrap();
        write
            .append(
                workset,
                &Record {
                    at: UnixMs(4),
                    event: Event::carrying(
                        lost,
                        vec![crate::record::Input {
                            role: rho_agent_types::Role::User,
                            message: Some(carried),
                            content: user_words("go").content,
                        }],
                    ),
                },
            )
            .unwrap();
        write.set_at_work(lost, Some(UnixMs(4)));
        write.commit();

        let pool = open_pool(dir.path(), db.clone()).await;
        pool.interrupt_lost_turns().await;
        let stops = |thread| -> Vec<rho_agent_types::Message> {
            db.read()
                .thread_messages(Some(thread), 100)
                .into_iter()
                .filter(|message| matches!(message.from, Address::System { .. }))
                .collect()
        };
        assert!(
            stops(other).is_empty() && stops(thread).is_empty(),
            "no stop"
        );
        assert!(db.read().at_work().is_empty());
        let ThreadWork::Interrupted { since } = (match &pool.thread_work().await[..] {
            [(at, work)] if *at == other => work.clone(),
            work => panic!("only the thread it works in: {work:?}"),
        }) else {
            panic!("interrupted");
        };
        assert!(since > UnixMs(4), "since the host came back: {since:?}");

        // A host that goes down again before anyone answers still says it.
        drop(pool);
        let pool = open_pool(dir.path(), db.clone()).await;
        pool.interrupt_lost_turns().await;
        assert_eq!(
            pool.thread_work().await,
            [(other, ThreadWork::Interrupted { since })]
        );

        // A turn it takes after, as a reply wakes it, ends it.
        let mut write = db.write().await;
        write
            .append(
                workset,
                &Record {
                    at: UnixMs(since.0 + 1),
                    event: Event::carrying(lost, Vec::new()),
                },
            )
            .unwrap();
        write.commit();
        assert_eq!(pool.thread_work().await, []);
    }
}
