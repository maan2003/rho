//! Claude Code agent support.
//!
//! `rho-claude` owns the Claude Code protocol. This module owns the projection
//! from Claude protocol/transcript messages into Rho agent vocabulary.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::Write as _;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Context as _;
use camino::Utf8PathBuf;
use rho_agent_types::{
    AgentId, CallTiming, ContentPart, ExecTiming, MessageId, Rewind, Role, UnixMs, Wpos,
};
use rho_claude::{
    ClaudeCode, ClaudeCodeOptions, Effort, Model, PermissionMode, SdkMcpServer, Session,
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::entry::{Notice, RequestNotice, StartupFailure, Wake, compose, output_content};
use crate::inference::Inference;
use crate::log::ClaudeRewind;
use crate::record::{AgentSpec, Event, Record, Runtime};
use crate::store::AgentHead;
use crate::worker::host_client::{HostClient, StoreError};
use crate::worker::permissions::Permissions;
use crate::worker::python::{self, TurnEnd};
use crate::worker::shared::outbox::{Outbound, Outbox};
use crate::worker::shared::waiting::{Taken, Waiting};
use crate::{AgentStatus, InferenceState, RuntimeState};

pub(crate) mod projection;
pub(crate) mod python_host;

use projection::{
    ClaudeStreamItem, Projection, compacted_row, reply_row, results_row, said_so_far,
};

#[derive(Clone)]
pub struct ClaudeAgent {
    status: Arc<RwLock<AgentStatus>>,
    control: mpsc::UnboundedSender<ClaudeControl>,
}

impl ClaudeAgent {
    pub fn status(&self) -> AgentStatus {
        self.status.read().expect("poison").clone()
    }

    /// Say the whole tail again: a client just started looking.
    pub fn tell_tail(&self) {
        let _ = self.control.send(ClaudeControl::TellTail);
    }

    /// Queue an input. Returns once the loop has it; the request that carries
    /// it writes its row.
    pub(crate) async fn input(
        &self,
        content: Vec<ContentPart>,
        role: Role,
        message: Option<MessageId>,
    ) -> anyhow::Result<()> {
        let (queued, reply) = oneshot::channel();
        self.control
            .send(ClaudeControl::Input {
                content,
                role,
                message,
                queued,
            })
            .map_err(|_| anyhow::anyhow!("Claude agent stopped before it took the input"))?;
        reply
            .await
            .map_err(|_| anyhow::anyhow!("Claude agent stopped before it took the input"))
    }

    pub fn compact(&self) {
        let _ = self.control.send(ClaudeControl::Compact);
    }

    pub(crate) async fn retire(&self) -> anyhow::Result<()> {
        let (reply, result) = oneshot::channel();
        self.control
            .send(ClaudeControl::Retire(reply))
            .map_err(|_| anyhow::anyhow!("agent loop is closed"))?;
        result
            .await
            .map_err(|_| anyhow::anyhow!("agent loop is closed"))?
    }

    pub fn cancel(&self) {
        let _ = self.control.send(ClaudeControl::Cancel);
    }

    /// Try a failed turn again, if what it ran on has changed since.
    pub fn retry(&self) {
        let _ = self.control.send(ClaudeControl::Retry);
    }

    pub async fn rewind(&self, back: Rewind) -> anyhow::Result<()> {
        let (reply, result) = oneshot::channel();
        self.control
            .send(ClaudeControl::Rewind { back, reply })
            .map_err(|_| anyhow::anyhow!("Claude agent control loop is closed"))?;
        result
            .await
            .map_err(|_| anyhow::anyhow!("Claude agent control loop is closed"))?
    }
}

#[derive(Clone, Copy)]
enum ClaudeStartMode {
    New,
    Resume,
    Fork {
        source_session_id: Uuid,
        resume_at: Uuid,
    },
}

enum ClaudeControl {
    Retire(oneshot::Sender<anyhow::Result<()>>),
    /// An input for the next request that can carry it; `queued` is told once
    /// the loop has it.
    Input {
        content: Vec<ContentPart>,
        role: Role,
        message: Option<MessageId>,
        queued: oneshot::Sender<()>,
    },
    Compact,
    Cancel,
    /// A failed turn goes again when its account, model or effort has
    /// changed since it failed: switching the Claude account unblocks an
    /// agent the old account stopped (`usage.md`, `switch claude account`).
    Retry,
    Rewind {
        back: Rewind,
        reply: oneshot::Sender<anyhow::Result<()>>,
    },
    /// Tell the live tail whole, for a client that just started looking.
    TellTail,
}

async fn end_process(process: ClaudeCode, call_open: bool) -> anyhow::Result<()> {
    if call_open {
        process.kill().await
    } else {
        process.close().await
    }
}

/// A request whose call is answered, and whose text waits for that turn's
/// result.
struct Following {
    text: Vec<ContentPart>,
    turn: Uuid,
    /// All the request carried: its row goes in when the text goes.
    taken: Taken,
    notices: Vec<RequestNotice>,
    timing: Option<CallTiming>,
}

/// What the running Claude Code process was started with: a change to any
/// of it restarts the process at the next send.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Launch {
    account: String,
    model: Model,
    effort: Effort,
}

fn startup_failed_state(failure: &StartupFailure) -> InferenceState {
    InferenceState::Failed {
        error: failure.error.clone(),
        since: Some(failure.since),
    }
}

pub(crate) struct ClaudeLoop {
    /// The Claude configuration this agent runs against, handed down from
    /// the agent host rather than resolved here.
    claude: rho_claude::accounts::ClaudePaths,
    /// The workset's, fixed for the run of its process.
    permissions: Arc<Permissions>,
    inference: Inference,
    agent_id: AgentId,
    /// Where Claude Code runs and where new notebooks start.
    root: Utf8PathBuf,
    /// The session the process runs: the spec's, or a pending rewind's.
    session_id: Uuid,
    start_mode: ClaudeStartMode,
    process: Option<ClaudeCode>,
    claude_prompt_path: Option<tempfile::TempPath>,
    /// The generated `settings.json` of a Python-mode agent, kept alive for
    /// the same reason as the prompt.
    claude_settings_path: Option<tempfile::TempPath>,
    /// Rho's Claude Code plugin, written once and loaded by every spawn.
    claude_plugin_dir: Option<tempfile::TempDir>,
    /// What the running process was spawned with, so a switch of account,
    /// model or effort is noticed at the next send.
    launched: Option<Launch>,
    /// The CLI said this turn that its account cannot reach the model; the
    /// turn's failure then says what to do about it on the host.
    authentication_failed: bool,
    /// The CLI said this turn that its account's allowance is used up, and
    /// when it resets if it said; the turn's failure is then a stop that
    /// names the account (`usage.md`).
    allowance_empty: Option<EmptyAllowance>,
    /// When the turn an empty allowance failed goes again on the same
    /// account: soon after the allowance resets, so its card clears once
    /// the account has room (`usage.md`) without the user's word.
    allowance_retry: Option<UnixMs>,
    /// The notebook, once the first spawn has built it. Outlives the
    /// process: cells keep running across a respawn.
    python: Option<python_host::PythonHost>,
    outbox: Arc<Outbox>,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    awaiting: bool,
    /// The model called `end_turn()` since the loop last settled.
    ended: bool,
    archived: bool,
    waiting: Waiting,
    /// When the boundary said to ask it again, if it can change by itself.
    python_recheck: Option<UnixMs>,
    stream_items: BTreeMap<usize, ClaudeStreamItem>,
    /// The exec calls of the response in flight, and how far each has got.
    /// The request that answers one carries its timing.
    response_execs: BTreeMap<usize, CallTiming>,
    /// Turns written to Claude Code that it has not echoed yet.
    /// A request whose text waits for the turn its answer ended.
    following: Option<Following>,
    /// `/compact` waits for the turn that is running.
    compact_wanted: bool,
    /// Usage of the in-flight message: `message_start` seeds it,
    /// `message_delta` overlays the final counts (`message_start`'s
    /// `input_tokens` is a streaming placeholder). Snapshots are taken as-is,
    /// never accumulated — stream-json repeats usage per content block.
    turn_usage: Option<rho_claude::protocol::TokenUsage>,
    cancelling: bool,
    pending_rewind: bool,
    execution_generation: u64,
    inference_state: InferenceState,
    status: Arc<RwLock<AgentStatus>>,
    control_rx: mpsc::UnboundedReceiver<ClaudeControl>,
    /// The loop's own address, for the tasks it starts (the sidecar, the
    /// file watch).
    host: Arc<HostClient>,
    /// The agent's head as the host last told it; its spec says the model
    /// and effort of the next launch.
    head: AgentHead,
    head_updates: tokio::sync::watch::Receiver<Option<AgentHead>>,
    /// What the projection of Claude's log keeps from one line to the
    /// next: usage already told, calls awaiting their result's times.
    projection: Projection,
}

/// The complete volatile observation made from Claude's process and notebook
/// facts.
fn claude_status(
    inference: &InferenceState,
    python: Option<&python_host::PythonHost>,
    awaiting_human: bool,
    archived: bool,
    queued: usize,
) -> AgentStatus {
    AgentStatus {
        runtime: claude_runtime(inference, python, awaiting_human, archived),
        queued,
    }
}
fn claude_runtime(
    inference: &InferenceState,
    python: Option<&python_host::PythonHost>,
    awaiting_human: bool,
    archived: bool,
) -> RuntimeState {
    RuntimeState {
        inference: if matches!(inference, InferenceState::Responding)
            && python.is_some_and(python_host::PythonHost::has_pending)
        {
            InferenceState::Idle
        } else {
            inference.clone()
        },
        running_tasks: python.map_or(0, python_host::PythonHost::running_tasks),
        awaiting_human,
        checkin_at: python.and_then(python_host::PythonHost::checkin_at),
        archived,
        stale: false,
        may_change_runtime_kind: false,
    }
}

impl ClaudeLoop {
    pub(crate) async fn shutdown(&mut self) -> anyhow::Result<()> {
        let open = self.call_open();
        self.forget_pending_exec();
        let python = async {
            if let Some(python) = &mut self.python {
                python.shutdown().await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        let process = async {
            if let Some(process) = self.process.take() {
                end_process(process, open).await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        let (python, process) = tokio::join!(python, process);
        python?;
        process
    }

    /// `root` is where Claude Code runs and new notebooks start.
    pub(crate) async fn load(
        agent_id: AgentId,
        host: Arc<HostClient>,
        inference: Inference,
        claude: rho_claude::accounts::ClaudePaths,
        permissions: Arc<Permissions>,
        root: Utf8PathBuf,
    ) -> anyhow::Result<(ClaudeAgent, Self)> {
        let mut head = host.head().await?;
        let Runtime::Claude { session_id, .. } = head.spec.runtime else {
            anyhow::bail!("cannot load a native agent with the Claude runtime");
        };
        // A moved agent's file is where its old place looked, until it is
        // brought here; found nowhere, the session is one never spoken to.
        let mut sessions = vec![session_id];
        if let Some(rewind) = &head.claude_rewind {
            sessions.push(rewind.session_id);
            sessions.push(rewind.source_session_id);
        }
        for session in sessions {
            if let Err(error) =
                rho_claude::relocate_session_transcript(&claude.projects(), session, &root).await
            {
                eprintln!(
                    "rho-agent: Claude session {session} of {} stays where it was: {error:#}",
                    agent_id.encoded()
                );
            }
        }
        // The transcript's rows come from the stream; a load reads the file
        // only to settle a rewind that was cut short.
        let (session_id, start_mode, pending_rewind) = if let Some(rewind) =
            head.claude_rewind.clone()
        {
            let resumed = rho_claude::read_session_messages_by_id(
                &claude.projects(),
                rewind.session_id,
                &root,
                rho_claude::SessionMessagesOptions::default(),
            )
            .await?;
            let materialized = match rewind.resume_at {
                Some(resume_at) => {
                    rho_claude::session_messages_through_assistant(&resumed, resume_at).is_some()
                }
                None => !resumed.is_empty(),
            };
            if materialized {
                finish_rewind(&host, agent_id, &mut head, rewind.session_id).await?;
                (rewind.session_id, ClaudeStartMode::Resume, false)
            } else {
                // A hard-killed fork can leave a partial JSONL that reserves
                // its session id without containing the copied boundary.
                // Rotate the pending destination before retrying.
                let session_id = Uuid::new_v4();
                let rewind = ClaudeRewind {
                    session_id,
                    ..rewind
                };
                host.append(Event::RewindPending {
                    agent: agent_id,
                    rewind: Some(rewind.clone()),
                })
                .await?;
                let source = rho_claude::read_session_messages_by_id(
                    &claude.projects(),
                    rewind.source_session_id,
                    &root,
                    rho_claude::SessionMessagesOptions::default(),
                )
                .await?;
                if let Some(resume_at) = rewind.resume_at {
                    anyhow::ensure!(
                        rho_claude::session_messages_through_assistant(&source, resume_at)
                            .is_some(),
                        "Claude rewind point is no longer in the transcript"
                    );
                }
                let start_mode = match rewind.resume_at {
                    Some(resume_at) => ClaudeStartMode::Fork {
                        source_session_id: rewind.source_session_id,
                        resume_at,
                    },
                    None => ClaudeStartMode::New,
                };
                (session_id, start_mode, true)
            }
        } else {
            // A file for the session means it has been spoken to.
            let start_mode =
                match rho_claude::find_session_transcript(&claude.projects(), session_id, &root)
                    .await?
                {
                    Some(_) => ClaudeStartMode::Resume,
                    None => ClaudeStartMode::New,
                };
            (session_id, start_mode, false)
        };
        let archived = head.native.archived;
        let status = Arc::new(RwLock::new(AgentStatus::default()));
        let (control, control_rx) = mpsc::unbounded_channel();
        let (outbox, outbound) = Outbox::new();
        host.observe(&status);
        let runtime = Self {
            head_updates: host.names(),
            host,
            claude,
            permissions,
            inference,
            agent_id,
            root,
            session_id,
            start_mode,
            process: None,
            claude_prompt_path: None,
            claude_settings_path: None,
            claude_plugin_dir: None,
            launched: None,
            authentication_failed: false,
            allowance_empty: None,
            allowance_retry: None,
            python: None,
            outbox,
            outbound,
            awaiting: false,
            ended: false,
            archived,
            waiting: Waiting::default(),
            python_recheck: None,
            stream_items: BTreeMap::new(),
            response_execs: BTreeMap::new(),
            following: None,
            compact_wanted: false,
            turn_usage: None,
            cancelling: false,
            pending_rewind,
            execution_generation: 0,
            inference_state: head
                .startup_failure
                .as_ref()
                .map_or(InferenceState::Idle, startup_failed_state),
            status: Arc::clone(&status),
            control_rx,
            head,
            projection: Projection::new(agent_id),
        };
        runtime.published();
        Ok((ClaudeAgent { status, control }, runtime))
    }

    pub(crate) async fn run(&mut self) -> anyhow::Result<()> {
        self.published();
        // Only body deltas are frame-limited; lifecycle and notebook changes
        // continue to publish immediately. A delta only grows stream_items,
        // so the outbox drain and Python tick it skips run once a frame.
        let mut stream_frame = tokio::time::interval(Duration::from_millis(50));
        stream_frame.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut stream_dirty = false;
        loop {
            // The notebook can finish between iterations; compare against the
            // last published observation rather than freshly sampled facts.
            let initial_runtime = self.status.read().expect("poison").runtime.clone();
            let initial_execution_generation = self.execution_generation;
            if self.process.is_some() {
                let notify = self.python.as_ref().map(|host| host.notify());
                let recheck = self.python_recheck;
                let retry = self.allowance_retry;
                let event = {
                    let process = self.process.as_mut().expect("checked above");
                    let control_rx = &mut self.control_rx;
                    tokio::select! {
                        biased;
                        changed = self.head_updates.changed() => {
                            changed.context("agent host head connection closed")?;
                            self.head_changed().await?;
                            continue;
                        }
                        control = control_rx.recv() => ClaudeLoopEvent::Control(control),
                        Some(outbound) = self.outbound.recv() => ClaudeLoopEvent::Outbound(outbound),
                        _ = stream_frame.tick(), if stream_dirty => ClaudeLoopEvent::StreamFrame,
                        _ = python_wake(notify.as_deref(), recheck) => ClaudeLoopEvent::PythonWake,
                        _ = at(retry) => ClaudeLoopEvent::AllowanceReset,
                        event = process.next_event() => ClaudeLoopEvent::Protocol(Box::new(event)),
                    }
                };
                match event {
                    ClaudeLoopEvent::PythonWake => {
                        stream_dirty = false;
                    }
                    ClaudeLoopEvent::AllowanceReset => {
                        stream_dirty = false;
                        self.allowance_reset().await?;
                    }
                    ClaudeLoopEvent::StreamFrame => {
                        // Fall through the ordinary tick and turn-edge path:
                        // draining output or ticking Python can start or settle
                        // work even when the event only fired for a body frame.
                        stream_dirty = false;
                    }
                    ClaudeLoopEvent::Outbound(outbound) => {
                        stream_dirty = false;
                        self.outbound(outbound).await?;
                    }
                    ClaudeLoopEvent::Control(Some(control)) => {
                        stream_dirty = false;
                        self.handle_control(control).await?;
                    }
                    ClaudeLoopEvent::Control(None) => return Ok(()),
                    ClaudeLoopEvent::Protocol(event) => match *event {
                        Ok(Some(event)) => {
                            stream_dirty = matches!(&event,
                                rho_claude::ClaudeEvent::StreamEvent(stream)
                                if matches!(stream.event, rho_claude::protocol::MessageStreamEvent::ContentBlockDelta { .. }));
                            let turn_ended = matches!(&event, rho_claude::ClaudeEvent::Result(_));
                            self.handle_event(event).await?;
                            // What the turn held back goes now. A stop is
                            // handled inside its control, so it never gets
                            // here.
                            if turn_ended {
                                if self.turn_follows() {
                                    self.next_turn().await?;
                                } else if matches!(self.inference_state, InferenceState::Idle) {
                                    self.deliver_unread().await?;
                                }
                            }
                        }
                        Ok(None) => {
                            let waiting = self.waiting_in_call();
                            self.process = None;
                            self.forget_pending_exec();
                            self.recover_pending_rewind().await?;
                            // An exit without a result leaves the turn open;
                            // settle it as an error so the turn end is
                            // observable (attention, the parent's message).
                            let mid_turn = self.in_turn();
                            if waiting {
                                self.set_kind(InferenceState::Idle);
                            } else if mid_turn {
                                self.fail(anyhow::anyhow!(
                                    "Claude Code exited before finishing the turn"
                                ))
                                .await?;
                            }
                        }
                        Err(error) => {
                            self.process = None;
                            self.forget_pending_exec();
                            self.recover_pending_rewind().await?;
                            self.fail(error).await?;
                        }
                    },
                }
                // A body delta only appends to stream_items. Python wakes and
                // outbound/lifecycle events have their own higher-priority
                // branches, so do not rescan retained notebook sources or
                // rebuild provider context on every fragment.
                if stream_dirty {
                    continue;
                }
                self.drain_outbox().await?;
                self.python_tick().await?;
            } else {
                let control = tokio::select! {
                    control = self.control_rx.recv() => Some(control),
                    _ = at(self.allowance_retry) => { self.allowance_reset().await?; None }
                    Some(outbound) = self.outbound.recv() => { self.outbound(outbound).await?; None },
                    changed = self.head_updates.changed() => {
                        changed.context("agent host head connection closed")?;
                        self.head_changed().await?;
                        continue;
                    }
                };
                if let Some(control) = control {
                    let Some(control) = control else {
                        return Ok(());
                    };
                    self.handle_control(control).await?;
                }
            }
            self.drain_outbox().await?;
            let current = self.runtime_snapshot();
            if !stream_dirty
                || current != initial_runtime
                || self.execution_generation != initial_execution_generation
            {
                self.published();
                stream_dirty = false;
            }
            let settled = (initial_runtime.is_working() && !current.is_working())
                || (self.execution_generation != initial_execution_generation
                    && !current.is_working());
            // A failure the loop was not working towards, such as Claude
            // Code not starting, is a stop all the same: the transcript says
            // why. Each failure has its own time, so one already told is not
            // told again.
            let failed_anew = current.inference != initial_runtime.inference;
            if self.head.startup_failure.is_none()
                && (settled || failed_anew)
                && let InferenceState::Failed { error, .. } = &current.inference
            {
                self.notice(Notice::Stopped(error.clone())).await?;
            }
            if settled && std::mem::take(&mut self.ended) {
                self.turn_ended(TurnEnd::EndTurn, None);
            }
            if settled {
                self.published();
            }
        }
    }

    /// A changed runtime releases its launch failure and any waiting mail.
    async fn head_changed(&mut self) -> anyhow::Result<()> {
        let head = self.head_updates.borrow_and_update().clone();
        if let Some(mut head) = head {
            // This running loop may have logged its own failure after the
            // incoming snapshot was taken. Unrelated spec changes don't clear
            // it.
            let blocked = self.head.startup_failure.take();
            if self.head.spec.runtime == head.spec.runtime {
                head.startup_failure = blocked;
                self.head = head;
            } else {
                self.head = head;
                if blocked.is_some() {
                    self.set_kind(InferenceState::Idle);
                    if !self.waiting.is_empty() {
                        self.request(Vec::new()).await?;
                    }
                }
            }
            self.published();
        }
        Ok(())
    }

    async fn handle_control(&mut self, control: ClaudeControl) -> anyhow::Result<()> {
        match control {
            ClaudeControl::Retire(reply) => {
                if self.snapshot().settled()
                    && self.waiting.is_empty()
                    && (self.archived
                        || self
                            .python
                            .as_ref()
                            .is_none_or(python_host::PythonHost::retire_settled))
                {
                    let _ = reply.send(Ok(()));
                    // Freeze scheduling and admission at this serialized
                    // boundary. The outer driver cancels
                    // this future on agent host disconnect.
                    std::future::pending::<()>().await;
                } else {
                    let _ = reply.send(Err(anyhow::anyhow!("agent still has work")));
                }
            }
            ClaudeControl::Input {
                content,
                role,
                message,
                queued,
            } => {
                let _ = queued.send(());
                self.waiting.receive(role, message, content, UnixMs::now());
                if role == Role::User {
                    // The person's input ends a wait it answers.
                    self.awaiting = false;
                }
                if let Some(failure) = &self.head.startup_failure {
                    if role != Role::User
                        || message.is_none_or(|id| {
                            failure.tried_through.is_some_and(|through| id.0 <= through)
                        })
                    {
                        self.waiting.quiet();
                        return Ok(());
                    }
                    self.head.startup_failure = None;
                    self.set_kind(InferenceState::Idle);
                }
                if role != Role::System
                    && let Some(python) = &mut self.python
                {
                    python.input_arrived();
                }
                self.deliver_unread().await?;
            }
            ClaudeControl::Compact => {
                // A slash command goes alone, when no turn is running: inputs
                // and notebook output wait for the next turn.
                if self.archived {
                    return Ok(());
                }
                self.compact_wanted = true;
                if !self.in_turn() {
                    self.next_turn().await?;
                }
            }
            ClaudeControl::Cancel => {
                if self.head.startup_failure.is_some() {
                    return Ok(());
                }
                let kind = self.inference_state.clone();
                let busy = self.in_turn();
                self.compact_wanted = false;
                self.give_back_following().await?;
                self.cancelling = busy;
                let cell_ran = self
                    .python
                    .as_ref()
                    .is_some_and(|host| host.running_tasks() > 0);
                self.cancel_python().await?;
                self.waiting.quiet();
                if busy && self.process.is_some() {
                    let result =
                        tokio::time::timeout(Duration::from_secs(30), self.soft_cancel()).await;
                    if !matches!(result, Ok(Ok(()))) {
                        if let Ok(Err(error)) = result {
                            if error.is::<StoreError>() {
                                return Err(error);
                            }
                            eprintln!("rho-agent: Claude soft cancel failed: {error:#}");
                        } else {
                            eprintln!("rho-agent: Claude soft cancel timed out");
                        }
                        self.close_process().await?;
                    }
                } else if matches!(kind, InferenceState::Failed { .. }) {
                    self.close_process().await?;
                }
                self.cancelling = false;
                self.stream_items.clear();
                self.set_kind(InferenceState::Idle);
                if busy || cell_ran {
                    self.notice(Notice::Cancelled).await?;
                }
                self.recover_pending_rewind().await?;
            }
            ClaudeControl::Retry => {
                if self.goes_again() && self.launched.as_ref() != Some(&self.launch().await?) {
                    self.set_kind(InferenceState::Idle);
                    self.request(vec![RequestNotice::Relaunched]).await?;
                }
            }
            ClaudeControl::Rewind { back, reply } => {
                let result = self.rewind(back).await;
                if result.as_ref().is_err_and(|error| error.is::<StoreError>()) {
                    return result;
                }
                let _ = reply.send(result);
            }
            ClaudeControl::TellTail => {
                self.host.tell_tail();
                self.published();
            }
        }
        Ok(())
    }

    /// Whether a failed turn can go again: it failed, and nothing since
    /// took its place.
    fn goes_again(&self) -> bool {
        matches!(self.inference_state, InferenceState::Failed { .. })
            && !self.archived
            && !self.call_open()
    }

    /// The allowance that failed the last turn has reset: the turn goes
    /// again on the same account, in a new process, as after a switch.
    /// A turn the user started since has the account to itself.
    async fn allowance_reset(&mut self) -> anyhow::Result<()> {
        if self.allowance_retry.take().is_none() || !self.goes_again() {
            return Ok(());
        }
        self.close_process().await?;
        self.set_kind(InferenceState::Idle);
        self.request(vec![RequestNotice::Relaunched]).await
    }

    /// With no call open and no response going, the model hears of unread
    /// news at once: a person's always, reviving an archived agent; a `tool`
    /// input unless the agent is archived. Otherwise the boundary tells it
    /// (`python_tick`).
    async fn deliver_unread(&mut self) -> anyhow::Result<()> {
        let person = self.waiting.oldest(Role::User).is_some();
        let tool = self.waiting.oldest(Role::Tool).is_some();
        if person && self.archived {
            self.fresh_notebook().await?;
        }
        if self.archived || !(person || tool) {
            return Ok(());
        }
        if self.in_turn() || self.call_open() {
            return Ok(());
        }
        self.request(Vec::new()).await
    }

    /// Sends one request: it pulls what the notebook has said and what waits,
    /// and `compose` splits that by role. An open call is answered with the
    /// `tool` part. The rest opens a turn of its own. With a call open that
    /// answer ends the running turn, and the text waits for the turn's result,
    /// so Claude Code never holds text it could fold into a turn. The row goes
    /// in once the transport has all of it.
    async fn request(&mut self, mut notices: Vec<RequestNotice>) -> anyhow::Result<()> {
        if self.head.startup_failure.is_some() {
            return Ok(());
        }
        // Claude Code went on past the answer, so the text goes with this one.
        self.give_back_following().await?;
        let mut steps = Steps::new();
        if !self.call_open() {
            if let Err(error) = self.ensure_process().await {
                return self.fail_to_start(error).await;
            }
            steps.mark("process");
        }
        if let Some(report) = self.python.as_mut().and_then(|host| host.report()) {
            self.waiting.output(output_content(&report));
        }
        let open = self.call_open();
        let ends_turn_for_compact = self.compact_wanted && self.waiting_in_call();
        let taken = self.waiting.take(open);
        if !open && self.waiting.holds_tool() {
            notices.push(RequestNotice::Waiting);
        }
        let composed = compose(open, &notices, &taken.output, &taken.inputs);
        let user = composed.user.concat();
        // Rho names the line of the text, and a rewind forks there.
        let turn = (!user.is_empty()).then(Uuid::new_v4);
        if !open {
            if let Some(turn) = turn
                && !self.hand_off(user, turn).await?
            {
                self.waiting.put_back(taken);
                return Ok(());
            }
            steps.mark("written");
            self.projection.answered = None;
            self.append_request(taken, notices, turn, None).await?;
            steps.mark("logged");
            eprintln!(
                "rho-agent: Claude request of {} in {steps}",
                self.agent_id.encoded()
            );
            return Ok(());
        }
        let host = self.python.as_mut().expect("a call is open");
        let failed = host.latest_end().is_some_and(|end| end.failed);
        let pending = host.take_pending().expect("a call is open");
        let items = composed.result.iter().map(mcp_item).collect();
        let ends_turn = turn.is_some() || ends_turn_for_compact;
        // Claude Code samples the model after an error, whatever the
        // end-turn flag says, and a turn must follow this result.
        let mut result = rho_claude::mcp::tool_result(items, failed && !ends_turn);
        if ends_turn {
            // It ends the turn on this result without sampling the model.
            result["_meta"] = serde_json::json!({ "claude/endTurn": true });
        }
        let reply = serde_json::json!({
            "mcp_response": {
                "jsonrpc": "2.0", "id": pending.rpc_id,
                "result": result,
            },
        });
        let mut timing = self
            .response_execs
            .values()
            .find(|call| call.call == pending.exec_id)
            .cloned();
        if let Some(call) = &mut timing {
            call.timing.boundary_at = Some(UnixMs::now());
        }
        if !self.respond_control(&pending.request_id, Ok(reply)).await {
            // What it took waits for the next request. A future send
            // carries the output, and never reruns its source.
            self.waiting.put_back(taken);
            self.close_process().await?;
            return self
                .fail(anyhow::anyhow!(
                    "Claude Code output transport failed; notebook output is retained"
                ))
                .await;
        }
        steps.mark("written");
        self.projection.answered = Some(pending.exec_id);
        if let Some(call) = &mut timing {
            call.timing.handed_off_at = Some(UnixMs::now());
        }
        if let Some(turn) = turn {
            self.following = Some(Following {
                text: user,
                turn,
                taken,
                notices,
                timing,
            });
            self.published();
            return Ok(());
        }
        self.append_request(taken, notices, None, timing).await?;
        steps.mark("logged");
        eprintln!(
            "rho-agent: Claude request of {} in {steps}",
            self.agent_id.encoded()
        );
        Ok(())
    }

    async fn append_request(
        &self,
        taken: Taken,
        notices: Vec<RequestNotice>,
        turn: Option<Uuid>,
        timing: Option<CallTiming>,
    ) -> anyhow::Result<()> {
        self.host
            .append(Event::Request {
                agent: self.agent_id,
                output: taken.output,
                inputs: taken.inputs,
                notices,
                compact: false,
                turn,
                timing,
            })
            .await?;
        Ok(())
    }

    /// The ended turn left something to send.
    fn turn_follows(&self) -> bool {
        self.compact_wanted || self.following.is_some()
    }

    /// Sends what waits for a turn to end, one turn at a time.
    async fn next_turn(&mut self) -> anyhow::Result<()> {
        if std::mem::take(&mut self.compact_wanted) {
            if self.head.startup_failure.is_some() {
                return Ok(());
            }
            if let Err(error) = self.ensure_process().await {
                return self.fail_to_start(error).await;
            }
            let compact = vec![ContentPart::Text {
                text: "/compact".into(),
            }];
            self.hand_off(compact, Uuid::new_v4()).await?;
            return Ok(());
        }
        let Some(following) = self.following.take() else {
            return Ok(());
        };
        let Following {
            text,
            turn,
            taken,
            notices,
            timing,
        } = following;
        if self.hand_off(text, turn).await? {
            return self
                .append_request(taken, notices, Some(turn), timing)
                .await;
        }
        self.give_back(taken, notices, timing).await
    }

    /// The answer went but its text cannot follow it.
    async fn give_back_following(&mut self) -> anyhow::Result<()> {
        match self.following.take() {
            Some(following) => {
                self.give_back(following.taken, following.notices, following.timing)
                    .await
            }
            None => Ok(()),
        }
    }

    /// The row says what the answer carried, and the text waits for the next
    /// request.
    async fn give_back(
        &mut self,
        mut taken: Taken,
        mut notices: Vec<RequestNotice>,
        timing: Option<CallTiming>,
    ) -> anyhow::Result<()> {
        self.waiting.keep_text(&mut taken);
        // The model read a line here, so the row still answers the call.
        if compose(true, &notices, &taken.output, &taken.inputs)
            .result
            .is_empty()
        {
            notices.push(RequestNotice::NothingNew);
        }
        self.append_request(taken, notices, None, timing).await
    }

    /// The boundary says to look, with no call open.
    async fn wake_idle_model(&mut self, why: Wake) -> anyhow::Result<()> {
        let person = self.waiting.oldest(Role::User).is_some();
        let correction = self
            .python
            .as_ref()
            .is_some_and(python_host::PythonHost::prose_correction);
        let notice = if person {
            None
        } else if correction {
            Some(RequestNotice::PreviousResponseHadNoExec)
        } else if why == Wake::Checkin {
            Some(RequestNotice::Checkin)
        } else {
            Some(RequestNotice::NothingNew)
        };
        self.request(notice.into_iter().collect()).await
    }

    /// Writes one turn to the running process, which is between turns. A
    /// failed write fails the agent and returns `false`.
    async fn hand_off(&mut self, content: Vec<ContentPart>, uuid: Uuid) -> anyhow::Result<bool> {
        self.cancelling = false;
        self.execution_generation = self.execution_generation.wrapping_add(1);
        // A send starts the turn now: waiting for the CLI's first stream event
        // (seconds on a cold spawn) leaves the agent looking idle while it is
        // working.
        self.stream_items.clear();
        self.set_streaming_kind();
        let written = self
            .process
            .as_mut()
            .context("Claude Code process is not running")?
            .send_user_content_with_uuid(content, uuid.to_string())
            .await;
        match written {
            Ok(()) => Ok(true),
            Err(error) => {
                self.fail(error).await?;
                Ok(false)
            }
        }
    }

    async fn notice(&self, notice: Notice) -> anyhow::Result<()> {
        self.host
            .append(Event::Notice {
                agent: self.agent_id,
                notice,
            })
            .await?;
        Ok(())
    }

    /// Tell the policy the turn ended. It runs beside the loop, which its
    /// hook may call back into.
    fn turn_ended(&self, end: TurnEnd, error: Option<String>) {
        tokio::spawn(python::on_turn_end(self.agent_id, end, error));
    }

    async fn outbound(&mut self, outbound: Outbound) -> anyhow::Result<()> {
        match outbound {
            Outbound::EndTurn if !self.archived => {
                if let Some(python) = self.python.as_mut() {
                    python.end_turn();
                }
                self.awaiting = true;
                self.ended = true;
            }
            Outbound::EndTurn => {}
            Outbound::Archive => {
                self.archived = true;
                self.notice(Notice::Archived).await?;
                self.close_process().await?;
                if let Some(mut python) = self.python.take() {
                    python.shutdown().await?;
                }
                self.awaiting = false;
                self.ended = false;
                self.python_recheck = None;
                self.compact_wanted = false;
                self.stream_items.clear();
                self.set_kind(InferenceState::Idle);
                self.turn_ended(TurnEnd::Archived, None);
            }
        }
        self.published();
        Ok(())
    }

    async fn drain_outbox(&mut self) -> anyhow::Result<()> {
        while let Ok(outbound) = self.outbound.try_recv() {
            self.outbound(outbound).await?;
        }
        Ok(())
    }

    async fn fresh_notebook(&mut self) -> anyhow::Result<()> {
        self.archived = false;
        self.python = None;
        self.notice(Notice::FreshNotebook).await?;
        self.published();
        Ok(())
    }

    async fn close_process(&mut self) -> anyhow::Result<()> {
        self.give_back_following().await?;
        let open = self.call_open();
        self.forget_pending_exec();
        if let Some(process) = self.process.take() {
            end_process(process, open).await?;
        }
        Ok(())
    }

    fn call_open(&self) -> bool {
        self.python
            .as_ref()
            .is_some_and(python_host::PythonHost::has_pending)
    }

    /// The model called `end_turn()` and waits inside its open call. It has
    /// no work to lose.
    fn waiting_in_call(&self) -> bool {
        self.call_open()
            && self
                .python
                .as_ref()
                .is_some_and(python_host::PythonHost::ended)
    }

    /// Ends the process of a model waiting in its call, which leaves a model
    /// with no call open.
    async fn release_waiting_call(&mut self) -> anyhow::Result<()> {
        self.close_process().await?;
        self.set_kind(InferenceState::Idle);
        Ok(())
    }

    async fn soft_cancel(&mut self) -> anyhow::Result<()> {
        let interrupt_id = self
            .process
            .as_mut()
            .context("Claude Code process is not running")?
            .interrupt()
            .await?;
        let mut interrupt_done = false;
        let mut turn_over = false;

        loop {
            let event = self
                .process
                .as_mut()
                .context("Claude Code exited while cancelling")?
                .next_event()
                .await?
                .context("Claude Code exited while cancelling")?;
            match event {
                rho_claude::ClaudeEvent::ControlResponse(message)
                    if message.response.request_id == interrupt_id =>
                {
                    if message.response.subtype != "success" {
                        anyhow::bail!(
                            "{}",
                            message
                                .response
                                .error
                                .unwrap_or_else(|| "Claude Code rejected interrupt".to_owned())
                        );
                    }
                    // A turn it had not started yet, on a cold spawn, would run
                    // after the interrupt. Only a new process drops it.
                    anyhow::ensure!(
                        message
                            .response
                            .response
                            .as_ref()
                            .and_then(|response| response.get("still_queued"))
                            .and_then(serde_json::Value::as_array)
                            .is_none_or(Vec::is_empty),
                        "Claude Code still holds a turn"
                    );
                    interrupt_done = true;
                }
                rho_claude::ClaudeEvent::ControlResponse(_) => {}
                event => {
                    turn_over |= matches!(event, rho_claude::ClaudeEvent::Result(_));
                    self.handle_event(event).await?;
                }
            }
            if interrupt_done && turn_over {
                return Ok(());
            }
        }
    }

    async fn await_control_response(
        &mut self,
        request_id: String,
        fallback_error: &str,
    ) -> anyhow::Result<rho_claude::protocol::ControlResponse> {
        loop {
            let event = {
                let Some(process) = self.process.as_mut() else {
                    anyhow::bail!("Claude Code exited before applying effort");
                };
                process.next_event().await?
            };
            let Some(event) = event else {
                self.process = None;
                anyhow::bail!("Claude Code exited before applying effort");
            };
            match event {
                rho_claude::ClaudeEvent::ControlResponse(message)
                    if message.response.request_id == request_id =>
                {
                    if message.response.subtype == "success" {
                        return Ok(message.response);
                    }
                    anyhow::bail!(
                        "{}",
                        message
                            .response
                            .error
                            .unwrap_or_else(|| fallback_error.to_owned())
                    );
                }
                rho_claude::ClaudeEvent::ControlResponse(_) => {}
                event => self.handle_event(event).await?,
            }
        }
    }

    async fn rewind(&mut self, back: Rewind) -> anyhow::Result<()> {
        anyhow::ensure!(
            back != Rewind::Turns(0),
            ":rewind turns must be greater than zero"
        );
        if self.waiting_in_call() {
            self.release_waiting_call().await?;
        }
        anyhow::ensure!(
            matches!(
                self.inference_state,
                InferenceState::Idle | InferenceState::Failed { .. }
            ),
            ":rewind is only available while idle or errored; use :cancel first"
        );
        let rows = self.host.history().await?;
        let (to, sent) =
            rewind_point(&rows, back).context("no recorded model turn can be rewound")?;
        let root = self.root.clone();
        let (source_session_id, messages) = if self.pending_rewind {
            match self.start_mode {
                ClaudeStartMode::Fork {
                    source_session_id,
                    resume_at,
                } => {
                    let source = rho_claude::read_session_messages_by_id(
                        &self.claude.projects(),
                        source_session_id,
                        &root,
                        rho_claude::SessionMessagesOptions::default(),
                    )
                    .await?;
                    let messages =
                        rho_claude::session_messages_through_assistant(&source, resume_at)
                            .context("Claude rewind point is no longer in the transcript")?;
                    (source_session_id, messages)
                }
                ClaudeStartMode::New => (self.session_id, Vec::new()),
                ClaudeStartMode::Resume => unreachable!("pending rewind must retain its source"),
            }
        } else {
            let messages = rho_claude::read_session_messages_by_id(
                &self.claude.projects(),
                self.session_id,
                &root,
                rho_claude::SessionMessagesOptions::default(),
            )
            .await?;
            (self.session_id, messages)
        };
        // A turn cancelled before Claude Code took it never reached the
        // session: forgetting starts at the next one that did.
        let resume_at = sent
            .iter()
            .find_map(|turn| resume_before(&messages, *turn))
            .context("the turn to rewind to has not reached Claude Code's transcript")?;

        if let Some(process) = self.process.take() {
            process.close().await?;
        }

        let new_session_id = Uuid::new_v4();
        self.session_id = new_session_id;
        self.start_mode = match resume_at {
            Some(resume_at) => ClaudeStartMode::Fork {
                source_session_id,
                resume_at,
            },
            None => ClaudeStartMode::New,
        };
        self.append(vec![
            Event::Rewound {
                agent: self.agent_id,
                to,
            },
            Event::RewindPending {
                agent: self.agent_id,
                rewind: Some(ClaudeRewind {
                    source_session_id,
                    session_id: new_session_id,
                    resume_at,
                }),
            },
        ])
        .await?;
        self.pending_rewind = true;
        // The rows from `to` are no longer history: the head folded again
        // without them.
        self.archived = self.host.head().await?.native.archived;

        self.inference_state = InferenceState::Idle;
        self.stream_items.clear();
        self.turn_usage = None;
        self.published();
        Ok(())
    }

    /// Append rows together, at one time.
    async fn append(&self, events: Vec<Event<'static>>) -> anyhow::Result<()> {
        let at = UnixMs::now();
        self.host
            .append_batch(
                events
                    .into_iter()
                    .map(|event| Record { at, event })
                    .collect(),
            )
            .await?;
        Ok(())
    }

    /// The model and effort the spec asks for.
    fn spec(&self) -> anyhow::Result<(Model, Effort)> {
        match self.head.spec.runtime {
            Runtime::Claude { model, effort, .. } => Ok((model, effort)),
            Runtime::Native { .. } => {
                anyhow::bail!("the agent's spec is no longer a Claude runtime")
            }
        }
    }

    fn permission_mode(&self) -> PermissionMode {
        match *self.permissions {
            Permissions::Bypass => PermissionMode::Bypass,
            Permissions::Auto { .. } => PermissionMode::Auto,
        }
    }

    /// The model the running process was started with.
    fn running_model(&self) -> Model {
        self.launched
            .as_ref()
            .expect("Claude Code events come from a launched process")
            .model
    }

    /// What the next process should start with.
    async fn launch(&self) -> anyhow::Result<Launch> {
        let (model, effort) = self.spec()?;
        Ok(Launch {
            account: self.host.claude_account().await?,
            model,
            effort,
        })
    }

    async fn ensure_process(&mut self) -> anyhow::Result<()> {
        // The account is global and switching it moves every agent. It lands
        // here, at a turn boundary, rather than the moment it is switched:
        // the process holds a namespace with the old account mounted, and
        // killing it mid-turn would throw away the answer in flight. A new
        // model or effort in the spec lands the same way.
        let launch = self.launch().await?;
        let (model, effort) = (launch.model, launch.effort);
        if self.process.is_some() {
            if self.launched.as_ref() == Some(&launch) {
                return Ok(());
            }
            eprintln!(
                "rho-agent: restarting {} on Claude account {} with {:?} at {:?}",
                self.agent_id.encoded(),
                launch.account,
                launch.model,
                launch.effort
            );
            self.close_process().await?;
        }
        let cwd = self.root.clone();
        let session = match self.start_mode {
            ClaudeStartMode::New => Session::New {
                session_id: self.session_id,
            },
            ClaudeStartMode::Resume => Session::Resume {
                session_id: self.session_id,
            },
            ClaudeStartMode::Fork {
                source_session_id,
                resume_at,
            } => Session::Fork {
                session_id: self.session_id,
                source_session_id,
                resume_at,
            },
        };
        let mut options = ClaudeCodeOptions::new(
            cwd.clone(),
            model,
            effort,
            self.permission_mode(),
            self.session_id,
        );
        options.session = session;
        options.set_env("RHO_AGENT_ID", self.agent_id.encoded().to_string());
        self.ensure_python().await?;
        // Tool search would defer the one tool behind a lookup; the deny
        // list in the generated settings removes ToolSearch too. The
        // timeout is the CLI's ceiling on an open exec call.
        options.set_env("ENABLE_TOOL_SEARCH", "false");
        options.set_env(
            "MCP_TOOL_TIMEOUT",
            rho_claude::mcp::EXEC_TIMEOUT.as_millis().to_string(),
        );
        let (account_dir, target) = self
            .configure_claude_home(&mut options, &launch.account)
            .await?;
        let mut command = options.command().await?;
        rho_fs_view::command_stdio_only(&mut command);
        command.current_dir(&cwd);
        rho_claude::namespace::prepare(
            &mut command,
            &target,
            account_dir.as_std_path(),
            self.claude.projects().as_std_path(),
            self.claude_prompt_path.as_deref().expect("prompt prepared"),
            self.claude_settings_path.as_deref(),
        )?;
        self.process = Some(ClaudeCode::spawn_command(command).await?);
        self.launched = Some(launch);
        if !self.pending_rewind {
            self.start_mode = ClaudeStartMode::Resume;
        }
        if self.python.is_some() {
            let request_id = self
                .process
                .as_mut()
                .expect("spawned above")
                .initialize_sdk_mcp(&[SdkMcpServer {
                    name: rho_claude::mcp::SERVER_NAME.to_owned(),
                    timeout: Some(rho_claude::mcp::EXEC_TIMEOUT),
                }])
                .await?;
            self.await_control_response(request_id, "Claude Code rejected the Python MCP server")
                .await
                .context("register the Python notebook with Claude Code")?;
        }
        Ok(())
    }

    /// Builds the notebook on the first spawn. It lives as long as the
    /// loop: a respawned CLI finds the same globals and running cells.
    async fn ensure_python(&mut self) -> anyhow::Result<()> {
        if self.python.is_some() {
            return Ok(());
        }
        let (shell, exports) = crate::worker::shared::tools::host_tools(
            &self.root,
            self.agent_id,
            Some(&self.inference),
            Some(&self.host),
            Some(&self.outbox),
            false,
        );
        let notify = Arc::new(tokio::sync::Notify::new());
        let notebook = rho_notebook::Notebook::new(
            shell,
            exports,
            Arc::clone(&notify),
            Some(python::on_notebook(self.agent_id)),
        )
        .await
        .map_err(|error| anyhow::anyhow!("Python notebook failed to start: {error}"))?;
        self.python = Some(python_host::PythonHost::new(notebook, notify));
        Ok(())
    }

    /// Prepare provider-owned files; only the child launcher mounts them.
    async fn configure_claude_home(
        &mut self,
        options: &mut rho_claude::ClaudeCodeOptions,
        account: &str,
    ) -> anyhow::Result<(camino::Utf8PathBuf, std::path::PathBuf)> {
        let config_home = self.claude.config_home().to_owned();
        // The namespace mounts these, and a missing mount source or target
        // there fails namespace creation rather than the spawn.
        std::fs::create_dir_all(config_home.join("projects"))
            .with_context(|| format!("create Claude config directory {config_home}"))?;
        let account_dir = self.claude.prepare(account)?;
        // Claude keeps `.claude.json` (the account itself, and its
        // credentials) in `$HOME`, not in the config directory, so no mount
        // over `~/.claude` alone could switch accounts. Naming the mount
        // point as the config directory is what pulls that file inside it.
        // The value is the same for every account: only the mount underneath
        // it differs.
        let target = config_home.clone().into_std_path_buf();
        options.set_env("CLAUDE_CONFIG_DIR", target.to_string_lossy());
        let prompt = python::instructions(self.agent_id)
            .await
            .context("the policy's instructions")?;
        // Keep one source inode alive for the lifetime of the view namespace.
        // Unlinking a bind-mounted source makes the target pathname disappear
        // inside that namespace, so a rewrite has to reuse this file rather
        // than replace it.
        write_generated_source(
            &mut self.claude_prompt_path,
            "rho-claude-prompt-",
            ".md",
            &prompt,
        )?;
        let plugin_dir = match &self.claude_plugin_dir {
            Some(dir) => dir,
            None => {
                let dir = tempfile::Builder::new()
                    .prefix("rho-claude-plugin-")
                    .tempdir()
                    .context("create the Claude plugin directory")?;
                self.claude_plugin_dir.insert(dir)
            }
        };
        let plugin_dir = Utf8PathBuf::try_from(plugin_dir.path().to_owned())
            .context("Claude plugin directory path is not valid UTF-8")?;
        rho_claude::plugin::write(&plugin_dir)?;
        options.plugin_dir = Some(plugin_dir);
        // A Python-mode agent runs on the account's own settings with every
        // Claude tool denied, so the notebook is all the model has. The
        // generated file covers the account's `settings.json`, and in an
        // auto workset its review trusts what the workset's policy says.
        {
            let base = self.claude.account_settings(account)?;
            let mut settings = rho_claude::settings::deny_all_but_own_tools(&base);
            if let Permissions::Auto { environment } = &*self.permissions {
                settings = rho_claude::settings::with_auto_mode(settings, environment.as_deref());
            }
            let text = serde_json::to_string_pretty(&settings)?;
            write_generated_source(
                &mut self.claude_settings_path,
                "rho-claude-settings-",
                ".json",
                &text,
            )?;
        }
        Ok((account_dir, target))
    }
    async fn handle_event(&mut self, event: rho_claude::ClaudeEvent) -> anyhow::Result<()> {
        match event {
            rho_claude::ClaudeEvent::System(message) => {
                self.handle_system_message(message).await?;
            }
            rho_claude::ClaudeEvent::ControlResponse(_) => {}
            rho_claude::ClaudeEvent::ControlRequest(message) => {
                self.handle_control_request(message).await?;
            }
            // One content block, finished: its row, then the live tail
            // lets go of the streamed copy. A subagent's blocks are its
            // own.
            rho_claude::ClaudeEvent::Assistant(message) => {
                if message.parent_tool_use_id.is_some() {
                    return Ok(());
                }
                self.authentication_failed |= message.authentication_failed();
                if message.allowance_empty() {
                    self.allowance_empty.get_or_insert_default();
                }
                match reply_row(
                    &message,
                    usage_model(self.running_model()),
                    &mut self.projection,
                ) {
                    Ok(Some(event)) => {
                        self.host.append(event).await?;
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!(
                        "rho-agent: Claude message {} of {} skipped: {error:#}",
                        message.uuid.as_deref().unwrap_or("?"),
                        self.agent_id.encoded()
                    ),
                }
                self.release_block(&message.message.content);
            }
            // A call's results.
            rho_claude::ClaudeEvent::User(message) => {
                if message.parent_tool_use_id.is_none() && !message.is_synthetic.unwrap_or(false) {
                    match results_row(&message, &self.projection) {
                        Ok(Some(event)) => {
                            self.host.append(event).await?;
                        }
                        Ok(None) => {}
                        Err(error) => eprintln!(
                            "rho-agent: Claude message {} of {} skipped: {error:#}",
                            message.uuid.as_deref().unwrap_or("?"),
                            self.agent_id.encoded()
                        ),
                    }
                }
            }
            rho_claude::ClaudeEvent::Result(message) => {
                let successful = !message.is_error;
                let authentication_failed = std::mem::take(&mut self.authentication_failed);
                let allowance_empty = self.allowance_empty.take();
                // Only the turn an empty allowance failed goes again by
                // itself; any later end of a turn says its own.
                self.allowance_retry = None;
                if let Some(host) = &mut self.python {
                    host.turn_ended(
                        rho_agent_types::UnixMs::now(),
                        !self.response_execs.is_empty(),
                    );
                    // A turn that ends with a call still open is the CLI
                    // having given up on it (its timeout, or an abort);
                    // answer it anyway so the notebook takes the next one.
                    if let Some(pending) = host.take_pending() {
                        let reply = serde_json::json!({
                            "mcp_response": {
                                "jsonrpc": "2.0",
                                "id": pending.rpc_id,
                                "result": {
                                    "content": [{ "type": "text", "text": "the call was abandoned before the cell reported" }],
                                    "isError": true,
                                },
                            },
                        });
                        self.respond_control(&pending.request_id, Ok(reply)).await;
                    }
                }
                if self.cancelling {
                    self.stream_items.clear();
                    self.set_kind(InferenceState::Idle);
                } else if message.is_error && authentication_failed {
                    let account = match &self.launched {
                        Some(launched) => launched.account.clone(),
                        None => self.host.claude_account().await?,
                    };
                    self.fail(anyhow::anyhow!("{}", not_logged_in(&account)))
                        .await?;
                } else if message.is_error
                    && let Some(allowance) = allowance_empty
                {
                    let account = match &self.launched {
                        Some(launched) => launched.account.clone(),
                        None => self.host.claude_account().await?,
                    };
                    let said = message.failure_message();
                    self.fail(anyhow::anyhow!("{}", allowance.stop(&account, &said)))
                        .await?;
                    self.allowance_retry = allowance.retry_at(UnixMs::now());
                } else if message.is_error {
                    self.fail(anyhow::anyhow!("{}", message.failure_message()))
                        .await?;
                } else {
                    // CLI result prose is provider output, not a message to the
                    // human. What follows goes next: staying in the streaming
                    // state avoids a false turn end between them.
                    self.stream_items.clear();
                    if self.turn_follows() {
                        self.set_streaming_kind();
                    } else {
                        self.set_kind(InferenceState::Idle);
                    }
                }
                if self.pending_rewind
                    && successful
                    && !self.turn_follows()
                    && let Err(error) = self.complete_rewind().await
                {
                    if error.is::<StoreError>() {
                        return Err(error);
                    }
                    self.rotate_pending_rewind().await?;
                    self.fail(error.context("finalize rewound Claude session"))
                        .await?;
                }
            }
            rho_claude::ClaudeEvent::StreamEvent(event) => {
                let message_stopped = matches!(
                    &event.event,
                    rho_claude::protocol::MessageStreamEvent::MessageStop
                );
                if let Err(error) = self.handle_stream_event(event.event).await {
                    self.fail(error).await?;
                    return Ok(());
                }
                if message_stopped && !self.stream_items.is_empty() {
                    // The SDK message ended; any remaining tail is no longer
                    // streaming. Finished assistant rows release their own
                    // blocks after they are committed.
                    self.stream_items.clear();
                    self.set_streaming_kind();
                }
                if message_stopped && let Some(usage) = self.turn_usage.take() {
                    let turn_usage = crate::log::AgentUsageBucket {
                        model: usage_model(self.running_model()),
                        input_tokens: usage.input_tokens.unwrap_or(0),
                        cache_read_tokens: usage.cache_read_input_tokens.unwrap_or(0),
                        cache_write_tokens: usage.cache_creation_input_tokens.unwrap_or(0),
                        cache_write_1h_tokens: usage
                            .cache_creation
                            .as_ref()
                            .and_then(|cache| cache.ephemeral_1h_input_tokens)
                            .unwrap_or(0),
                        output_tokens: usage.output_tokens.unwrap_or(0),
                        requests: 1,
                        ..crate::log::AgentUsageBucket::default()
                    };
                    self.host.record_usage(turn_usage).await?;
                    self.published();
                }
            }
            rho_claude::ClaudeEvent::RateLimitEvent(event) => {
                if event.rate_limit_info.rejected() {
                    self.allowance_empty = Some(EmptyAllowance {
                        resets_at: event.rate_limit_info.resets_at,
                    });
                }
            }
            rho_claude::ClaudeEvent::Other => {}
        }
        Ok(())
    }

    /// A request from the CLI: with the notebook registered, its MCP
    /// traffic. The handshake and listing are answered here; an exec call
    /// is answered when the boundary says so, from `python_tick`.
    async fn handle_control_request(
        &mut self,
        message: rho_claude::protocol::ControlRequestMessage,
    ) -> anyhow::Result<()> {
        use rho_claude::protocol::ControlRequest;
        let request_id = message.request_id;
        let reply = match message.request {
            ControlRequest::McpMessage {
                server_name,
                message: rpc,
            } if server_name == rho_claude::mcp::SERVER_NAME => {
                match rho_claude::mcp::handle_rpc(&rpc) {
                    rho_claude::mcp::Rpc::Reply(value) => {
                        Ok(serde_json::json!({ "mcp_response": value }))
                    }
                    rho_claude::mcp::Rpc::Ignore => Ok(serde_json::json!({})),
                    rho_claude::mcp::Rpc::Exec {
                        id,
                        exec_id,
                        source,
                    } => {
                        if self.cancelling
                            || self.response_execs.values().next().map(|call| &call.call)
                                != Some(&exec_id)
                        {
                            Err("Only the first exec in a provider response may run. This call was not executed; earlier side effects are not undone.".into())
                        } else if self.python.as_ref().is_none_or(|host| !host.can_admit()) {
                            Err(
                                "The notebook is unavailable or already has an open exec reply."
                                    .into(),
                            )
                        } else {
                            let now = UnixMs::now();
                            match self.python.as_mut().expect("checked above").exec(
                                request_id.clone(),
                                id,
                                exec_id,
                                source,
                                now,
                            ) {
                                Some(refused) => Ok(serde_json::json!({ "mcp_response": refused })),
                                None => return Ok(()),
                            }
                        }
                    }
                }
            }
            ControlRequest::McpMessage { server_name, .. } => {
                Err(format!("unknown MCP server {server_name}"))
            }
            ControlRequest::Other => Err("unsupported control request".to_owned()),
        };
        self.respond_control(&request_id, reply).await;
        Ok(())
    }

    async fn respond_control(
        &mut self,
        request_id: &str,
        reply: Result<serde_json::Value, String>,
    ) -> bool {
        let Some(process) = self.process.as_mut() else {
            return false;
        };
        let result = match reply {
            Ok(value) => process.respond_control(request_id, value).await,
            Err(error) => process.respond_control_error(request_id, &error).await,
        };
        if let Err(error) = result {
            eprintln!(
                "rho-agent: Claude control response of {} failed: {error:#}",
                self.agent_id.encoded()
            );
            false
        } else {
            true
        }
    }

    /// Asks the boundary whether the model should hear from the notebook,
    /// and acts on the answer. A working model with no call open hears it at
    /// its next call or turn end.
    async fn python_tick(&mut self) -> anyhow::Result<()> {
        if let Some(end) = self
            .python
            .as_mut()
            .and_then(python_host::PythonHost::take_end)
        {
            self.host
                .append(Event::CellEnded {
                    agent: self.agent_id,
                    end,
                })
                .await?;
        }
        // A model waiting in its call would never get to the command.
        if self.compact_wanted && self.waiting_in_call() {
            return self.request(vec![RequestNotice::NothingNew]).await;
        }
        let now = UnixMs::now();
        let idle = matches!(self.inference_state, InferenceState::Idle)
            && self.process.is_some()
            && !self.pending_rewind;
        let Some(host) = self.python.as_mut() else {
            return Ok(());
        };
        let open = host.has_pending();
        let why = match host.decide(
            open || idle,
            self.waiting.oldest(Role::User),
            self.waiting.oldest(Role::Tool),
            self.archived,
            now,
        ) {
            python_host::Boundary::No { recheck } => {
                self.python_recheck = recheck;
                return Ok(());
            }
            python_host::Boundary::Now { why } => why,
        };
        self.python_recheck = None;
        if !open {
            return if idle {
                self.wake_idle_model(why).await
            } else {
                Ok(())
            };
        }
        // A model waiting in its call has no turn to lose, so a new account,
        // model or effort lands now. The next process hears of this as a
        // model with no call open.
        if self.waiting_in_call() && self.launched.as_ref() != Some(&self.launch().await?) {
            self.release_waiting_call().await?;
            return self.wake_idle_model(why).await;
        }
        let notice = if why == Wake::Checkin {
            RequestNotice::Checkin
        } else {
            RequestNotice::NothingNew
        };
        self.request(vec![notice]).await
    }

    /// Stops the notebook's cells and answers an open exec call as
    /// cancelled, ahead of the interrupt that abandons it on the CLI's side.
    async fn cancel_python(&mut self) -> anyhow::Result<()> {
        let Some(host) = self.python.as_mut() else {
            return Ok(());
        };
        if let Some(pending) = host.cancel(UnixMs::now()) {
            let reply = serde_json::json!({
                "mcp_response": {
                    "jsonrpc": "2.0",
                    "id": pending.rpc_id,
                    // Not an error: Claude Code samples the model again after
                    // one, whatever the end-turn flag says.
                    "result": {
                        "content": [{ "type": "text", "text": "cancelled by the user" }],
                        "_meta": { "claude/endTurn": true },
                    },
                },
            });
            self.respond_control(&pending.request_id, Ok(reply)).await;
        }
        Ok(())
    }

    /// The process that was waiting on an exec call is gone; the cells run
    /// on and say what they have to the next one.
    fn forget_pending_exec(&mut self) {
        if let Some(host) = self.python.as_mut() {
            host.take_pending();
        }
        self.python_recheck = None;
    }

    /// The block's row is in: its streamed copy leaves the tail, which
    /// is told again without it (a shorter tail empties the client's and
    /// says the rest).
    fn release_block(&mut self, content: &[rho_claude::protocol::AssistantContent]) {
        use rho_claude::protocol::AssistantContent;
        let Some(block) = content.first() else {
            return;
        };
        let Some(index) = self.stream_items.iter().find_map(|(index, item)| {
            matches!(
                (block, item),
                (AssistantContent::Text { .. }, ClaudeStreamItem::Text(_))
                    | (
                        AssistantContent::Thinking { .. },
                        ClaudeStreamItem::Thinking(_)
                    )
                    | (
                        AssistantContent::ToolUse { .. },
                        ClaudeStreamItem::ToolUse { .. }
                    )
            )
            .then_some(*index)
        }) else {
            return;
        };
        self.stream_items.remove(&index);
        self.set_streaming_kind();
    }

    async fn complete_rewind(&mut self) -> anyhow::Result<()> {
        if !self.pending_rewind {
            return Ok(());
        }
        self.close_process().await?;
        let root = self.root.clone();
        let messages = rho_claude::read_session_messages_by_id(
            &self.claude.projects(),
            self.session_id,
            &root,
            rho_claude::SessionMessagesOptions::default(),
        )
        .await?;
        let materialized = match self.start_mode {
            ClaudeStartMode::Fork { resume_at, .. } => {
                rho_claude::session_messages_through_assistant(&messages, resume_at).is_some()
            }
            ClaudeStartMode::New => !messages.is_empty(),
            ClaudeStartMode::Resume => true,
        };
        anyhow::ensure!(
            materialized,
            "rewound Claude transcript did not materialize"
        );
        finish_rewind(&self.host, self.agent_id, &mut self.head, self.session_id).await?;
        self.pending_rewind = false;
        self.start_mode = ClaudeStartMode::Resume;
        Ok(())
    }

    async fn rotate_pending_rewind(&mut self) -> anyhow::Result<()> {
        let (source_session_id, resume_at) = match self.start_mode {
            ClaudeStartMode::Fork {
                source_session_id,
                resume_at,
            } => (source_session_id, Some(resume_at)),
            ClaudeStartMode::New => (self.session_id, None),
            ClaudeStartMode::Resume => return Ok(()),
        };
        self.session_id = Uuid::new_v4();
        self.host
            .append(Event::RewindPending {
                agent: self.agent_id,
                rewind: Some(ClaudeRewind {
                    source_session_id,
                    session_id: self.session_id,
                    resume_at,
                }),
            })
            .await?;
        Ok(())
    }

    async fn recover_pending_rewind(&mut self) -> anyhow::Result<()> {
        if self.pending_rewind
            && let Err(error) = self.complete_rewind().await
        {
            if error.is::<StoreError>() {
                return Err(error);
            }
            self.rotate_pending_rewind().await?;
        }
        Ok(())
    }

    /// A retry Claude Code makes by itself ([`Self::retrying`]), or a
    /// compaction: its row, then what the policy gives the model back, as
    /// `system` inputs the next request delivers.
    async fn handle_system_message(
        &mut self,
        message: rho_claude::protocol::SystemMessage,
    ) -> anyhow::Result<()> {
        let compact_metadata = match message {
            rho_claude::protocol::SystemMessage::CompactBoundary {
                compact_metadata, ..
            } => compact_metadata,
            message => {
                if let Some((delay, error)) = cli_retry(&message)
                    && !self.cancelling
                {
                    self.retrying(delay, error);
                }
                return Ok(());
            }
        };
        self.host
            .append(compacted_row(&self.projection, compact_metadata.as_ref()))
            .await?;
        let texts = python::on_compaction(self.agent_id)
            .await
            .unwrap_or_else(|error| {
                eprintln!("rho: {error:#}");
                Vec::new()
            });
        for text in texts {
            self.waiting.receive(
                Role::System,
                None,
                vec![ContentPart::Text { text }],
                UnixMs::now(),
            );
        }
        self.published();
        Ok(())
    }

    /// The loop's state as readers see it.
    fn snapshot(&self) -> AgentStatus {
        claude_status(
            &self.inference_state,
            self.python.as_ref(),
            self.awaiting,
            self.archived,
            self.waiting.news() + usize::from(self.following.is_some()),
        )
    }

    fn runtime_snapshot(&self) -> RuntimeState {
        claude_runtime(
            &self.inference_state,
            self.python.as_ref(),
            self.awaiting,
            self.archived,
        )
    }

    /// The loop's state changed: publish the status, and say what changed
    /// in the tail if anyone is looking. Every row this loop writes is
    /// committed before the state moves, so the tail follows its row.
    fn published(&self) {
        *self.status.write().expect("poison") = self.snapshot();
        self.host.published();
    }

    fn set_kind(&mut self, kind: InferenceState) {
        self.inference_state = kind;
        self.published();
    }

    fn set_streaming_kind(&mut self) {
        self.set_kind(InferenceState::Responding);
    }

    /// A turn is with Claude Code: it answers, or retries a request that
    /// failed.
    fn in_turn(&self) -> bool {
        matches!(
            self.inference_state,
            InferenceState::Responding | InferenceState::Retrying { .. }
        )
    }

    /// Claude Code retries a failed request by itself after `delay`: the
    /// agent is retrying, in one streak from its first failure until an
    /// answer streams, so the host sees it stuck as it would a native
    /// agent ([`rho_agent_types::ThreadWork::Stuck`]).
    fn retrying(&mut self, delay: Duration, error: String) {
        let now = UnixMs::now();
        let since = match self.inference_state {
            InferenceState::Retrying { since, .. } => since,
            _ => now,
        };
        self.set_kind(InferenceState::Retrying {
            at: now + delay,
            error,
            since,
        });
    }

    async fn fail_to_start(&mut self, error: anyhow::Error) -> anyhow::Result<()> {
        if error.is::<StoreError>() {
            return Err(error);
        }
        let failure = StartupFailure {
            error: format!("{error:#}"),
            since: UnixMs::now(),
            runtime: self.head.spec.runtime.clone(),
            tried_through: self.waiting.newest_user_mail().map(|id| id.0),
        };
        self.notice(Notice::StartupFailed(failure.clone())).await?;
        if let Err(error) = self.close_process().await {
            if error.is::<StoreError>() {
                return Err(error);
            }
            eprintln!("rho-agent: closing a partially started Claude process: {error:#}");
        }
        self.waiting.quiet();
        self.compact_wanted = false;
        self.ended = false;
        self.turn_ended(TurnEnd::Failed, Some(failure.error.clone()));
        let state = startup_failed_state(&failure);
        self.head.startup_failure = Some(failure);
        self.set_kind(state);
        Ok(())
    }

    async fn fail(&mut self, error: anyhow::Error) -> anyhow::Result<()> {
        if error.is::<StoreError>() {
            return Err(error);
        }
        // The whole chain, as the native loop tells it: the outer context
        // alone does not say what went wrong.
        let error = anyhow::anyhow!("{error:#}");

        if let Some(host) = &mut self.python {
            host.failed(UnixMs::now(), Arc::from(error.to_string()));
        }
        self.waiting.quiet();
        self.compact_wanted = false;
        self.give_back_following().await?;
        // The row first, so what Claude had said is kept and the tail
        // the loop tells next follows it.
        let partial = said_so_far(&self.stream_items);
        self.host
            .append(Event::Failed {
                agent: self.agent_id,
                partial,
                error: Cow::Owned(error.to_string()),
                retrying: false,
            })
            .await?;
        self.ended = false;
        self.turn_ended(TurnEnd::Failed, Some(error.to_string()));
        self.stream_items.clear();
        self.set_kind(InferenceState::Failed {
            error: error.to_string(),
            since: Some(UnixMs::now()),
        });
        Ok(())
    }

    async fn handle_stream_event(
        &mut self,
        event: rho_claude::protocol::MessageStreamEvent,
    ) -> anyhow::Result<()> {
        match &event {
            rho_claude::protocol::MessageStreamEvent::MessageStart { .. } => {
                self.response_execs.clear()
            }
            rho_claude::protocol::MessageStreamEvent::ContentBlockStart {
                index,
                content_block: rho_claude::protocol::StreamContentBlock::ToolUse { id, name, .. },
            } if name == rho_claude::mcp::model_tool_name(self.permission_mode()) => {
                let id = rho_agent_types::transcript::ExecId::try_from(id.as_str())?;
                self.response_execs.insert(
                    *index,
                    CallTiming {
                        call: id,
                        timing: ExecTiming {
                            first_block_at: Some(UnixMs::now()),
                            ..ExecTiming::default()
                        },
                    },
                );
            }
            rho_claude::protocol::MessageStreamEvent::ContentBlockStop { index } => {
                if let Some(call) = self.response_execs.get_mut(index) {
                    call.timing.arguments_finished_at = Some(UnixMs::now());
                }
            }
            rho_claude::protocol::MessageStreamEvent::MessageStop => {
                for call in self.response_execs.values_mut() {
                    call.timing.response_finished_at = Some(UnixMs::now());
                }
            }
            _ => {}
        }
        match event {
            rho_claude::protocol::MessageStreamEvent::MessageStart { message } => {
                self.stream_items.clear();
                self.turn_usage = message.usage;
                self.set_streaming_kind();
            }
            rho_claude::protocol::MessageStreamEvent::ContentBlockStart {
                index,
                content_block,
            } => {
                let Some(item) = ClaudeStreamItem::from_content_block(content_block)? else {
                    return Ok(());
                };
                // A call the model misnamed has no place in the tail. Claude
                // Code answers it with an error, so the turn goes on without
                // it.
                if !item.named_well() {
                    return Ok(());
                }
                self.stream_items.insert(index, item);
                self.set_streaming_kind();
            }
            rho_claude::protocol::MessageStreamEvent::ContentBlockDelta { index, delta } => {
                if let Some(item) = self.stream_items.get_mut(&index) {
                    item.apply_delta(delta)?;
                    // stream_items owns the partial bytes until a block closes
                    // or a failure needs them.
                    self.inference_state = InferenceState::Responding;
                }
            }
            // The block's own event may have let it go already.
            rho_claude::protocol::MessageStreamEvent::ContentBlockStop { index } => {
                if self.stream_items.contains_key(&index) {
                    self.set_streaming_kind();
                }
            }
            rho_claude::protocol::MessageStreamEvent::Error { error } => {
                anyhow::bail!(
                    "{}",
                    error
                        .message
                        .or(error.error_type)
                        .unwrap_or_else(|| "Claude stream error".to_owned())
                );
            }
            rho_claude::protocol::MessageStreamEvent::MessageDelta { delta: _, usage } => {
                if let Some(usage) = usage {
                    match &mut self.turn_usage {
                        Some(turn_usage) => merge_usage(turn_usage, usage),
                        None => self.turn_usage = Some(usage),
                    }
                }
            }
            rho_claude::protocol::MessageStreamEvent::MessageStop
            | rho_claude::protocol::MessageStreamEvent::Ping
            | rho_claude::protocol::MessageStreamEvent::Other => {}
        }
        Ok(())
    }
}

/// Wakes when a notebook cell has something new, or when the boundary said
/// to ask it again. Never, for an agent without a notebook.
async fn python_wake(
    notify: Option<&tokio::sync::Notify>,
    recheck: Option<rho_agent_types::UnixMs>,
) {
    let Some(notify) = notify else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = notify.notified() => {}
        _ = at(recheck) => {}
    }
}

/// Waits until `at`, or for ever when there is no time to wait for.
async fn at(at: Option<UnixMs>) {
    match at {
        Some(at) => {
            let wait = at.0.saturating_sub(UnixMs::now().0);
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
        None => std::future::pending().await,
    }
}

enum ClaudeLoopEvent {
    StreamFrame,
    PythonWake,
    /// The allowance that failed the last turn has reset.
    AllowanceReset,
    Outbound(Outbound),
    Control(Option<ClaudeControl>),
    Protocol(Box<anyhow::Result<Option<rho_claude::ClaudeEvent>>>),
}

/// Where a rewind of `turns` goes: the position of the `turns`-th last
/// request handed over as a new Claude turn. A request that only answers
/// a pending call has no session line and cannot start another turn.
fn rewind_point(rows: &[(Wpos, Record<'_>)], back: Rewind) -> Option<(Wpos, Vec<Uuid>)> {
    let handed_off: Vec<_> = rows
        .iter()
        .filter_map(|(pos, record)| match &record.event {
            Event::Request {
                turn: Some(turn), ..
            } => Some((*pos, *turn)),
            _ => None,
        })
        .collect();
    let starts: Vec<Wpos> = handed_off.iter().map(|(pos, _)| *pos).collect();
    let index = back.first_taken(&starts)?;
    let (pos, _) = *handed_off.get(index)?;
    Some((
        pos,
        handed_off[index..].iter().map(|(_, turn)| *turn).collect(),
    ))
}

/// Where a session forked to forget the user message `uuid` and all after
/// it resumes: the last assistant message before it, or `None` for a
/// fresh session. `None` outside when the message is not there.
fn resume_before(messages: &[rho_claude::SessionMessage], uuid: Uuid) -> Option<Option<Uuid>> {
    let selected = messages.iter().position(|message| message.uuid == uuid)?;
    Some(
        messages[..selected]
            .iter()
            .rfind(|message| message.kind == rho_claude::SessionMessageKind::Assistant)
            .map(|message| message.uuid),
    )
}

/// The rewound session `session_id` materialized: it is the spec's
/// session now, and the rewind is no longer pending.
async fn finish_rewind(
    host: &HostClient,
    agent: AgentId,
    head: &mut AgentHead,
    session_id: Uuid,
) -> anyhow::Result<()> {
    let mut spec: AgentSpec = head.spec.clone();
    let Runtime::Claude {
        session_id: session,
        ..
    } = &mut spec.runtime
    else {
        anyhow::bail!("the agent's spec is no longer a Claude runtime");
    };
    *session = session_id;
    let at = UnixMs::now();
    host.append_batch(vec![
        Record {
            at,
            event: Event::AgentChanged {
                agent,
                spec: spec.clone(),
            },
        },
        Record {
            at,
            event: Event::RewindPending {
                agent,
                rewind: None,
            },
        },
    ])
    .await?;
    head.spec = spec;
    head.claude_rewind = None;
    Ok(())
}

/// What Claude Code said of an account whose allowance is used up: when
/// it resets, as a Unix time, if it said.
#[derive(Debug, Default)]
struct EmptyAllowance {
    resets_at: Option<i64>,
}

/// What a turn that failed for want of allowance says: which account, and
/// when it resets when known, from the rate limit's time or else the CLI's
/// own words (`resets 5:30pm (UTC)`).
const ALLOWANCE_EMPTY: &str = "allowance empty";

/// How long after its reset an allowance is tried again: the provider's
/// clock and the host's may differ a little.
const RESET_GRACE: Duration = Duration::from_secs(60);
/// The soonest a turn an empty allowance failed goes again by itself, so a
/// reset already past, or one the provider keeps reporting, never relaunches
/// in a loop.
const RETRY_AFTER_AT_LEAST: Duration = Duration::from_secs(5 * 60);

impl EmptyAllowance {
    /// When the turn it failed at `now` goes again: once it has reset, if
    /// the CLI said when. Without a time, the user switching the account,
    /// or writing again, is what moves it.
    fn retry_at(&self, now: UnixMs) -> Option<UnixMs> {
        let resets = UnixMs(u64::try_from(self.resets_at?).ok()? * 1_000);
        Some((resets + RESET_GRACE).max(now + RETRY_AFTER_AT_LEAST))
    }

    fn stop(&self, account: &str, said: &str) -> String {
        let resets = self
            .resets_at
            .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
            .map(|at| at.format("%b %-d %H:%M UTC").to_string())
            .or_else(|| {
                said.split_once("resets ")
                    .map(|(_, when)| rho_agent_types::one_line(when))
                    .filter(|when| !when.is_empty())
            });
        match resets {
            Some(resets) => format!("claude/{account} {ALLOWANCE_EMPTY} · resets {resets}"),
            None => format!("claude/{account} {ALLOWANCE_EMPTY}"),
        }
    }
}

/// The account whose allowance ran out, if that is what a failure says
/// ([`EmptyAllowance::stop`]): the agent is fine and goes on once the user
/// switches the account, so its thread says so rather than a stop mail.
pub(crate) fn empty_allowance_account(reason: &str) -> Option<&str> {
    let head = reason.split(" · ").next()?;
    head.strip_prefix("claude/")?
        .strip_suffix(ALLOWANCE_EMPTY)?
        .strip_suffix(' ')
        .filter(|account| !account.is_empty())
}

/// What a turn that failed for want of a login says, in the host's words:
/// which account it is and what to run on the host about it.
/// When Claude Code retries a request it says so, `api_retry` in the
/// stream (`api_error` with a delay in older versions): how long until it
/// tries again, and what failed, in its words.
fn cli_retry(message: &rho_claude::protocol::SystemMessage) -> Option<(Duration, String)> {
    use rho_claude::protocol::SystemMessage;
    fn said(error: Option<&serde_json::Value>) -> String {
        match error {
            Some(serde_json::Value::String(text)) => text.clone(),
            Some(serde_json::Value::Object(fields)) => match fields.get("message") {
                Some(serde_json::Value::String(text)) => text.clone(),
                _ => serde_json::Value::Object(fields.clone()).to_string(),
            },
            Some(other) => other.to_string(),
            None => "request failed".to_owned(),
        }
    }
    match message {
        SystemMessage::ApiRetry {
            retry_delay_ms,
            error_status,
            error,
            ..
        } => {
            let said = said(error.as_ref());
            let error = match error_status {
                Some(status) => format!("{status} {said}"),
                None => said,
            };
            let delay = Duration::from_secs_f64(retry_delay_ms.unwrap_or(0.0).max(0.0) / 1000.0);
            Some((delay, error))
        }
        SystemMessage::ApiError {
            retry_in_ms: Some(delay),
            error,
            ..
        } => Some((Duration::from_millis(*delay), said(error.as_ref()))),
        _ => None,
    }
}

fn not_logged_in(account: &str) -> String {
    format!(
        "Claude account {account} is not logged in; on the host, run \
         `rho claude-account login {account}`, or `rho claude-account use <account>` \
         for one that is"
    )
}

fn usage_model(model: Model) -> crate::log::AgentUsageModel {
    match model {
        Model::Opus => crate::log::AgentUsageModel::OPUS,
        Model::Fable | Model::Sonnet | Model::Haiku => crate::log::AgentUsageModel::FABLE,
    }
}

/// An input's part as an item of an MCP tool result.
fn mcp_item(part: &ContentPart) -> serde_json::Value {
    use base64::Engine as _;
    match part {
        ContentPart::Text { text } => rho_claude::mcp::text_item(text),
        ContentPart::Image {
            media_type, data, ..
        } => serde_json::json!({
            "type": "image",
            "data": base64::engine::general_purpose::STANDARD.encode(data),
            "mimeType": media_type,
        }),
    }
}

/// Overlays the fields a later usage snapshot reports onto an earlier one,
/// keeping earlier values for fields the update omits.
fn merge_usage(
    base: &mut rho_claude::protocol::TokenUsage,
    update: rho_claude::protocol::TokenUsage,
) {
    base.input_tokens = update.input_tokens.or(base.input_tokens);
    base.output_tokens = update.output_tokens.or(base.output_tokens);
    base.cache_creation_input_tokens = update
        .cache_creation_input_tokens
        .or(base.cache_creation_input_tokens);
    base.cache_read_input_tokens = update
        .cache_read_input_tokens
        .or(base.cache_read_input_tokens);
    base.cache_creation = update.cache_creation.or(base.cache_creation.take());
}

/// Writes a generated file that a view namespace bind-mounts, reusing the
/// tempfile in `path` when there is one: the mount follows the inode.
fn write_generated_source(
    path: &mut Option<tempfile::TempPath>,
    prefix: &str,
    suffix: &str,
    contents: &str,
) -> anyhow::Result<Utf8PathBuf> {
    let (mut file, source) = if let Some(path) = path.as_ref() {
        let source = Utf8PathBuf::try_from(path.to_path_buf())
            .context("generated Claude tempfile path is not valid UTF-8")?;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .context("reopen generated Claude tempfile")?;
        (file, source)
    } else {
        let source_file = tempfile::Builder::new()
            .prefix(prefix)
            .suffix(suffix)
            .tempfile()
            .context("create generated Claude tempfile")?;
        let source = Utf8PathBuf::try_from(source_file.path().to_owned())
            .context("generated Claude tempfile path is not valid UTF-8")?;
        let (file, temp_path) = source_file.into_parts();
        *path = Some(temp_path);
        (file, source)
    };
    file.write_all(contents.as_bytes())
        .context("write generated Claude tempfile")?;
    file.flush().context("flush generated Claude tempfile")?;
    Ok(source)
}

/// How long each step of taking a message in took, for the log: the time
/// from a message to Claude Code is latency every reply pays.
struct Steps {
    start: std::time::Instant,
    last: std::time::Instant,
    marks: Vec<(&'static str, Duration)>,
}

impl Steps {
    fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            start: now,
            last: now,
            marks: Vec::new(),
        }
    }

    fn mark(&mut self, step: &'static str) {
        let now = std::time::Instant::now();
        self.marks.push((step, now - self.last));
        self.last = now;
    }
}

impl std::fmt::Display for Steps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}:", self.last - self.start)?;
        for (step, took) in &self.marks {
            write!(f, " {step} {took:?}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{WorksetId, WorksetKind};

    use super::*;
    use crate::store::StoreWrite as _;

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &rho_agent_types::AgentIdDomain(0)).unwrap()
    }

    fn row(pos: u64, event: Event<'static>) -> (Wpos, Record<'static>) {
        (
            Wpos(pos),
            Record {
                at: UnixMs(pos),
                event,
            },
        )
    }

    fn sent(agent: AgentId, role: Role, turn: Option<Uuid>) -> Event<'static> {
        Event::Request {
            agent,
            output: Vec::new(),
            inputs: vec![crate::record::Input {
                role,
                message: None,
                content: vec![ContentPart::Text { text: "x".into() }],
            }],
            notices: Vec::new(),
            compact: false,
            turn,
            timing: None,
        }
    }

    #[tokio::test]
    async fn quota_failure_reaches_live_status_and_the_persisted_failure() {
        let directory = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(directory.path().join("rho.redb"));
        let agent_id = agent(1);
        let workset = WorksetId([1; 6]);
        let mut write = db.write().await;
        write.init_store_tables();
        write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
        write
            .append(
                workset,
                &Record {
                    at: UnixMs(2),
                    event: Event::AgentCreated {
                        agent: agent_id,
                        spec: AgentSpec {
                            runtime: Runtime::Claude {
                                model: Model::Opus,
                                effort: Effort::High,
                                session_id: Uuid::new_v4(),
                            },
                            props: Default::default(),
                        },
                    },
                },
            )
            .unwrap();
        write.commit();
        // Its failure calls a policy hook, which needs the workset Python.
        crate::testing::python(agent_id, &db);
        let host = crate::testing::services_pair(db.clone(), agent_id, std::sync::Weak::new());
        let root = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let (agent, mut runtime) = ClaudeLoop::load(
            agent_id,
            host.clone(),
            crate::inference::testing::backend(),
            rho_claude::accounts::ClaudePaths::at(root.join("claude")),
            Arc::new(Permissions::Bypass),
            root,
        )
        .await
        .unwrap();
        let explanation = "You've hit your session limit · resets 5:30pm (UTC)";
        runtime
            .handle_event(rho_claude::ClaudeEvent::Result(
                serde_json::from_value(serde_json::json!({
                    "subtype": "success",
                    "is_error": true,
                    "result": explanation
                }))
                .unwrap(),
            ))
            .await
            .unwrap();
        assert!(matches!(
            agent.status().runtime.inference,
            InferenceState::Failed { error, since: Some(_) } if error == explanation
        ));
        assert!(
            host.history()
                .await
                .unwrap()
                .into_iter()
                .any(|(_, record)| matches!(
                    record.event,
                    Event::Failed { error, .. } if error == explanation
                ))
        );
    }

    /// An account whose allowance runs out stops its agent with a stop
    /// that names the account and when it resets, from the rate limit's
    /// time, or else the CLI's own words; with neither, it says no time.
    #[test]
    fn an_empty_allowance_names_the_account_and_when_it_resets() {
        let said = "You've hit your session limit · resets 5:30pm (UTC)";
        let timed = EmptyAllowance {
            resets_at: Some(1_783_173_000),
        };
        assert_eq!(
            timed.stop("work", said),
            "claude/work allowance empty · resets Jul 4 13:50 UTC"
        );
        let untimed = EmptyAllowance::default();
        assert_eq!(
            untimed.stop("work", said),
            "claude/work allowance empty · resets 5:30pm (UTC)"
        );
        assert_eq!(
            untimed.stop("main", "Rate limited"),
            "claude/main allowance empty"
        );
        assert_eq!(
            empty_allowance_account("claude/work allowance empty · resets 5:30pm (UTC)"),
            Some("work")
        );
        assert_eq!(
            empty_allowance_account(&untimed.stop("main", "Rate limited")),
            Some("main")
        );
        for other in [
            "You've hit your session limit · resets 5:30pm (UTC)",
            "cargo test: claude/work allowance empty",
            "claude/ allowance empty",
            "claude/work allowance emptyish",
        ] {
            assert_eq!(empty_allowance_account(other), None, "{other}");
        }
    }

    /// A Claude agent loaded on the `work` account, as a launch left it.
    async fn loaded(directory: &std::path::Path) -> (ClaudeAgent, ClaudeLoop) {
        let db = rho_db::RhoDb::open(directory.join("rho.redb"));
        let agent_id = agent(1);
        let workset = WorksetId([1; 6]);
        let mut write = db.write().await;
        write.init_store_tables();
        write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
        write
            .append(
                workset,
                &Record {
                    at: UnixMs(2),
                    event: Event::AgentCreated {
                        agent: agent_id,
                        spec: AgentSpec {
                            runtime: Runtime::Claude {
                                model: Model::Opus,
                                effort: Effort::High,
                                session_id: Uuid::new_v4(),
                            },
                            props: Default::default(),
                        },
                    },
                },
            )
            .unwrap();
        write.commit();
        crate::testing::python(agent_id, &db);
        let host = crate::testing::services_pair(db.clone(), agent_id, std::sync::Weak::new());
        let root = Utf8PathBuf::from_path_buf(directory.to_owned()).unwrap();
        let (agent, mut runtime) = ClaudeLoop::load(
            agent_id,
            host.clone(),
            crate::inference::testing::backend(),
            rho_claude::accounts::ClaudePaths::at(root.join("claude")),
            Arc::new(Permissions::Bypass),
            root,
        )
        .await
        .unwrap();
        runtime.launched = Some(Launch {
            account: "work".to_owned(),
            model: Model::Opus,
            effort: Effort::High,
        });
        (agent, runtime)
    }

    /// Claude Code retrying a failed request by itself is one retry streak
    /// from its first failure, which the host turns stuck after
    /// `STUCK_AFTER`, until an answer streams.
    #[tokio::test]
    async fn the_clis_retries_are_one_streak_until_an_answer_streams() {
        let directory = tempfile::tempdir().unwrap();
        let (agent, mut runtime) = loaded(directory.path()).await;
        let retry = |attempt: u64| {
            serde_json::from_value::<rho_claude::ClaudeEvent>(serde_json::json!({
                "type": "system",
                "subtype": "api_retry",
                "attempt": attempt,
                "max_retries": 10,
                "retry_delay_ms": 60_000,
                "error_status": 529,
                "error": "server_error",
            }))
            .unwrap()
        };
        let before = UnixMs::now();
        runtime.handle_event(retry(1)).await.unwrap();
        let InferenceState::Retrying { at, error, since } = agent.status().runtime.inference else {
            panic!("the agent retries");
        };
        assert_eq!(error, "529 server_error");
        assert!(since >= before && at >= since + Duration::from_secs(60));
        // The streak began at the first failure, not the newest.
        runtime.inference_state = InferenceState::Retrying {
            at,
            error,
            since: UnixMs(since.0 - 200_000),
        };
        runtime.handle_event(retry(2)).await.unwrap();
        let status = agent.status().runtime;
        assert!(matches!(
            status.inference,
            InferenceState::Retrying { since: kept, .. } if kept == UnixMs(since.0 - 200_000)
        ));
        let doing = rho_agent_types::Doing {
            activity: status.activity(),
            since: UnixMs(since.0 - 200_000),
        };
        assert_eq!(
            doing.stop(UnixMs::now()),
            Some(rho_agent_types::Stop::Stuck)
        );
        // A turn in flight while it retries takes no other.
        assert!(runtime.in_turn());
        runtime
            .handle_event(
                serde_json::from_value(serde_json::json!({
                    "type": "stream_event",
                    "event": {
                        "type": "message_start",
                        "message": {"id": "m", "model": "claude", "role": "assistant", "content": []},
                    },
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(agent.status().runtime.inference, InferenceState::Responding);
    }

    /// The CLI's rate limit, rejected, and its failed turn come together:
    /// the agent fails with the account's empty allowance, not the CLI's
    /// words, and a later failure for another reason says its own.
    #[tokio::test]
    async fn a_rejected_rate_limit_fails_the_turn_on_the_accounts_allowance() {
        let directory = tempfile::tempdir().unwrap();
        let (agent, mut runtime) = loaded(directory.path()).await;
        let said = "You've hit your session limit · resets 5:30pm (UTC)";
        let failed_with = |result: &str| {
            rho_claude::ClaudeEvent::Result(
                serde_json::from_value(serde_json::json!({
                    "subtype": "success",
                    "is_error": true,
                    "result": result,
                }))
                .unwrap(),
            )
        };
        runtime
            .handle_event(
                serde_json::from_value(serde_json::json!({
                    "type": "rate_limit_event",
                    "rate_limit_info": {
                        "status": "rejected",
                        "resetsAt": 1_783_173_000,
                        "rateLimitType": "five_hour"
                    }
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        runtime.handle_event(failed_with(said)).await.unwrap();
        let InferenceState::Failed { error, .. } = agent.status().runtime.inference else {
            panic!("the agent failed");
        };
        assert_eq!(
            error,
            "claude/work allowance empty · resets Jul 4 13:50 UTC"
        );

        // The CLI's own message says so too, with no rate limit event.
        runtime
            .handle_event(rho_claude::ClaudeEvent::Assistant(
                serde_json::from_value(serde_json::json!({
                    "type": "assistant",
                    "message": {
                        "id": "e0be9f8f-c1ab-49fa-a8f1-2b3400ade664",
                        "model": "<synthetic>",
                        "role": "assistant",
                        "content": [{"type": "text", "text": said}],
                    },
                    "parent_tool_use_id": null,
                    "session_id": Uuid::new_v4(),
                    "uuid": Uuid::new_v4(),
                    "error": "rate_limit",
                    "is_api_error_message": true,
                }))
                .unwrap(),
            ))
            .await
            .unwrap();
        runtime.handle_event(failed_with(said)).await.unwrap();
        let InferenceState::Failed { error, .. } = agent.status().runtime.inference else {
            panic!("the agent failed");
        };
        assert_eq!(error, "claude/work allowance empty · resets 5:30pm (UTC)");

        runtime
            .handle_event(failed_with("Overloaded"))
            .await
            .unwrap();
        assert!(matches!(
            agent.status().runtime.inference,
            InferenceState::Failed { error, .. } if error == "Overloaded"
        ));
    }

    /// Switching the Claude account moves a running agent: its next
    /// request launches on the new account, and a turn the old account
    /// failed goes again at once on the new one. A retry with nothing
    /// changed leaves a failure of the turn's own alone; an empty
    /// allowance goes again by itself once it resets
    /// (`an_empty_allowance_goes_again_on_the_same_account_once_it_resets`).
    #[tokio::test]
    async fn a_running_agent_picks_up_a_switched_claude_account() {
        use crate::db::AgentWriteTxnExt as _;
        let directory = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(directory.path().join("rho.redb"));
        let agent_id = agent(1);
        let workset = WorksetId([1; 6]);
        let mut write = db.write().await;
        write.init_store_tables();
        write.init_agent_tables();
        write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
        write
            .append(
                workset,
                &Record {
                    at: UnixMs(2),
                    event: Event::AgentCreated {
                        agent: agent_id,
                        spec: AgentSpec {
                            runtime: Runtime::Claude {
                                model: Model::Opus,
                                effort: Effort::High,
                                session_id: Uuid::new_v4(),
                            },
                            props: Default::default(),
                        },
                    },
                },
            )
            .unwrap();
        write.set_claude_account("main");
        write.commit();
        crate::testing::python(agent_id, &db);
        let host = crate::testing::services_pair(db.clone(), agent_id, std::sync::Weak::new());
        let root = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let paths = rho_claude::accounts::ClaudePaths::at(root.join("claude"));
        let (agent, mut runtime) = ClaudeLoop::load(
            agent_id,
            host.clone(),
            crate::inference::testing::backend(),
            paths.clone(),
            Arc::new(Permissions::Bypass),
            root,
        )
        .await
        .unwrap();
        // As if its process were running on the account in force.
        let running = runtime.launch().await.unwrap();
        assert_eq!(running.account, "main");
        runtime.launched = Some(running.clone());
        let explanation = "You've hit your session limit · resets 5:30pm (UTC)";
        runtime
            .handle_event(rho_claude::ClaudeEvent::Result(
                serde_json::from_value(serde_json::json!({
                    "subtype": "success",
                    "is_error": true,
                    "result": explanation
                }))
                .unwrap(),
            ))
            .await
            .unwrap();
        let rows_after_failure = host.history().await.unwrap().len();

        runtime.handle_control(ClaudeControl::Retry).await.unwrap();
        assert!(matches!(
            agent.status().runtime.inference,
            InferenceState::Failed { error, .. } if error == explanation
        ));
        assert_eq!(
            host.history().await.unwrap().len(),
            rows_after_failure,
            "on the same account, a failure of the turn's own waits for the user"
        );

        let mut write = db.write().await;
        write.set_claude_account("spare");
        write.commit();
        let next = runtime.launch().await.unwrap();
        assert_eq!(next.account, "spare", "the next request reads the switch");
        assert_ne!(
            runtime.launched.as_ref(),
            Some(&next),
            "so the running process is replaced at the next request"
        );

        // The launch builds the notebook's web tools, which speak TLS.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        runtime.handle_control(ClaudeControl::Retry).await.unwrap();
        // No Claude Code runs in a test, so the attempt fails to start;
        // it was made, on the new account.
        assert!(
            !matches!(
                agent.status().runtime.inference,
                InferenceState::Failed { ref error, .. } if error == explanation
            ),
            "the old account's failure is over: {:?}",
            agent.status().runtime.inference
        );
        assert!(
            paths.account_dir("spare").unwrap().exists(),
            "the retry launched on the switched account"
        );
        assert!(!paths.account_dir("main").unwrap().exists());
    }

    /// A turn an empty allowance failed goes again by itself once the
    /// allowance resets, on the same account and in a new process, so its
    /// card clears once the account has room (`usage.md`). This supersedes
    /// the failed turn waiting on the same account for the user: until the
    /// reset a retry still leaves it alone, and a turn that ends since
    /// takes the reset's place.
    #[tokio::test]
    async fn an_empty_allowance_goes_again_on_the_same_account_once_it_resets() {
        use crate::db::AgentWriteTxnExt as _;
        let directory = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(directory.path().join("rho.redb"));
        let agent_id = agent(1);
        let workset = WorksetId([1; 6]);
        let mut write = db.write().await;
        write.init_store_tables();
        write.init_agent_tables();
        write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
        write
            .append(
                workset,
                &Record {
                    at: UnixMs(2),
                    event: Event::AgentCreated {
                        agent: agent_id,
                        spec: AgentSpec {
                            runtime: Runtime::Claude {
                                model: Model::Opus,
                                effort: Effort::High,
                                session_id: Uuid::new_v4(),
                            },
                            props: Default::default(),
                        },
                    },
                },
            )
            .unwrap();
        write.set_claude_account("main");
        write.commit();
        crate::testing::python(agent_id, &db);
        let host = crate::testing::services_pair(db.clone(), agent_id, std::sync::Weak::new());
        let root = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let paths = rho_claude::accounts::ClaudePaths::at(root.join("claude"));
        let (agent, mut runtime) = ClaudeLoop::load(
            agent_id,
            host.clone(),
            crate::inference::testing::backend(),
            paths.clone(),
            Arc::new(Permissions::Bypass),
            root,
        )
        .await
        .unwrap();
        // As if its process were running on the account in force.
        let running = runtime.launch().await.unwrap();
        assert_eq!(running.account, "main");
        runtime.launched = Some(running.clone());
        let resets = UnixMs::now() + Duration::from_secs(3_600);
        let rejected = || -> rho_claude::ClaudeEvent {
            serde_json::from_value(serde_json::json!({
                "type": "rate_limit_event",
                "rate_limit_info": {
                    "status": "rejected",
                    "resetsAt": resets.0 / 1_000,
                    "rateLimitType": "five_hour"
                }
            }))
            .unwrap()
        };
        let failed_with = |result: &str| {
            rho_claude::ClaudeEvent::Result(
                serde_json::from_value(serde_json::json!({
                    "subtype": "success",
                    "is_error": true,
                    "result": result,
                }))
                .unwrap(),
            )
        };
        let allowance_fails = async |runtime: &mut ClaudeLoop| {
            runtime.handle_event(rejected()).await.unwrap();
            runtime
                .handle_event(failed_with("You've hit your session limit"))
                .await
                .unwrap();
        };
        let reset_at = UnixMs(resets.0 / 1_000 * 1_000) + RESET_GRACE;
        allowance_fails(&mut runtime).await;
        assert!(matches!(
            agent.status().runtime.inference,
            InferenceState::Failed { ref error, .. } if error.starts_with("claude/main allowance empty")
        ));
        assert_eq!(
            runtime.allowance_retry,
            Some(reset_at),
            "a minute after it resets"
        );

        runtime.handle_control(ClaudeControl::Retry).await.unwrap();
        assert!(
            !paths.account_dir("main").unwrap().exists(),
            "before the reset, a retry on the same account launches nothing"
        );
        runtime
            .handle_event(failed_with("Overloaded"))
            .await
            .unwrap();
        assert_eq!(runtime.allowance_retry, None, "a turn that ended since");
        runtime.allowance_reset().await.unwrap();
        assert!(!paths.account_dir("main").unwrap().exists());

        allowance_fails(&mut runtime).await;
        assert_eq!(runtime.allowance_retry, Some(reset_at));
        // The launch builds the notebook's web tools, which speak TLS.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        runtime.allowance_reset().await.unwrap();
        assert!(
            !matches!(
                agent.status().runtime.inference,
                InferenceState::Failed { ref error, .. } if error.starts_with("claude/main allowance empty")
            ),
            "the empty allowance's failure is over: {:?}",
            agent.status().runtime.inference
        );
        assert!(
            paths.account_dir("main").unwrap().exists(),
            "it went again on the same account"
        );
        assert_eq!(runtime.allowance_retry, None);
    }

    /// A reset already past, or one the provider keeps reporting, goes
    /// again no sooner than five minutes after the failure; without a time
    /// there is nothing to wait for.
    #[test]
    fn an_allowance_reset_never_retries_in_a_loop() {
        let now = UnixMs(10_000_000_000);
        let resets = |at: i64| {
            EmptyAllowance {
                resets_at: Some(at),
            }
            .retry_at(now)
        };
        assert_eq!(resets(1), Some(now + RETRY_AFTER_AT_LEAST));
        assert_eq!(resets(10_000_000), Some(now + RETRY_AFTER_AT_LEAST));
        assert_eq!(
            resets(10_000_000 + 3_600),
            Some(UnixMs((10_000_000 + 3_600) * 1_000) + RESET_GRACE)
        );
        assert_eq!(resets(-5), None, "no time before the epoch");
        assert_eq!(EmptyAllowance::default().retry_at(now), None);
    }

    /// A turn the CLI ends because its account holds no login fails with
    /// what to do on the host, not with the CLI's own `/login`, which is a
    /// command of a session the user never sees.
    #[tokio::test]
    async fn a_missing_login_fails_with_the_command_to_run_on_the_host() {
        let directory = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(directory.path().join("rho.redb"));
        let agent_id = agent(1);
        let workset = WorksetId([1; 6]);
        let mut write = db.write().await;
        write.init_store_tables();
        write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
        write
            .append(
                workset,
                &Record {
                    at: UnixMs(2),
                    event: Event::AgentCreated {
                        agent: agent_id,
                        spec: AgentSpec {
                            runtime: Runtime::Claude {
                                model: Model::Opus,
                                effort: Effort::High,
                                session_id: Uuid::new_v4(),
                            },
                            props: Default::default(),
                        },
                    },
                },
            )
            .unwrap();
        write.commit();
        crate::testing::python(agent_id, &db);
        let host = crate::testing::services_pair(db.clone(), agent_id, std::sync::Weak::new());
        let root = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let (agent, mut runtime) = ClaudeLoop::load(
            agent_id,
            host.clone(),
            crate::inference::testing::backend(),
            rho_claude::accounts::ClaudePaths::at(root.join("claude")),
            Arc::new(Permissions::Bypass),
            root,
        )
        .await
        .unwrap();
        runtime.launched = Some(Launch {
            account: "work".to_owned(),
            model: Model::Opus,
            effort: Effort::High,
        });
        // What Claude Code 2.1 writes with an empty account directory.
        let said = "Not logged in · Please run /login";
        runtime
            .handle_event(rho_claude::ClaudeEvent::Assistant(
                serde_json::from_value(serde_json::json!({
                    "type": "assistant",
                    "message": {
                        "id": "e0be9f8f-c1ab-49fa-a8f1-2b3400ade663",
                        "model": "<synthetic>",
                        "role": "assistant",
                        "content": [{"type": "text", "text": said}],
                    },
                    "parent_tool_use_id": null,
                    "session_id": Uuid::new_v4(),
                    "uuid": Uuid::new_v4(),
                    "error": "authentication_failed",
                    "is_api_error_message": true,
                }))
                .unwrap(),
            ))
            .await
            .unwrap();
        runtime
            .handle_event(rho_claude::ClaudeEvent::Result(
                serde_json::from_value(serde_json::json!({
                    "subtype": "success",
                    "is_error": true,
                    "result": said,
                }))
                .unwrap(),
            ))
            .await
            .unwrap();
        let InferenceState::Failed { error, .. } = agent.status().runtime.inference else {
            panic!("the agent failed");
        };
        assert_eq!(
            error,
            "Claude account work is not logged in; on the host, run \
             `rho claude-account login work`, or `rho claude-account use <account>` for one that is"
        );
        // A later failure for another reason says its own words.
        runtime
            .handle_event(rho_claude::ClaudeEvent::Result(
                serde_json::from_value(serde_json::json!({
                    "subtype": "success",
                    "is_error": true,
                    "result": "Overloaded",
                }))
                .unwrap(),
            ))
            .await
            .unwrap();
        assert!(matches!(
            agent.status().runtime.inference,
            InferenceState::Failed { error, since: Some(_) } if error == "Overloaded"
        ));
    }

    #[test]
    fn a_rewind_follows_session_handoffs_not_the_input_role() {
        let a = agent(1);
        let (first, message, second, third) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let rows = vec![
            row(1, sent(a, Role::User, Some(first))),
            row(3, sent(a, Role::Tool, Some(message))),
            row(5, sent(a, Role::System, None)),
            row(6, sent(a, Role::User, Some(second))),
            row(8, sent(a, Role::User, Some(third))),
        ];
        let turns = Rewind::Turns;
        assert_eq!(rewind_point(&rows, turns(1)), Some((Wpos(8), vec![third])));
        assert_eq!(
            rewind_point(&rows, turns(2)),
            Some((Wpos(6), vec![second, third]))
        );
        assert_eq!(
            rewind_point(&rows, turns(3)),
            Some((Wpos(3), vec![message, second, third]))
        );
        assert_eq!(
            rewind_point(&rows, turns(9)),
            Some((Wpos(1), vec![first, message, second, third])),
            "more turns than there are go back to the first"
        );
        assert_eq!(rewind_point(&rows[2..3], turns(1)), None);
    }

    #[test]
    fn a_fork_resumes_at_the_last_assistant_message_before_the_forgotten_turn() {
        let message = |kind, uuid| rho_claude::SessionMessage {
            kind,
            uuid,
            session_id: Uuid::nil(),
            message: serde_json::Value::Null,
            parent_tool_use_id: None,
            timestamp: None,
        };
        let ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
        use rho_claude::SessionMessageKind::{Assistant, User};
        let messages = vec![
            message(User, ids[0]),
            message(Assistant, ids[1]),
            message(Assistant, ids[2]),
            message(User, ids[3]),
            message(Assistant, ids[4]),
        ];
        assert_eq!(resume_before(&messages, ids[3]), Some(Some(ids[2])));
        assert_eq!(resume_before(&messages, ids[0]), Some(None));
        assert_eq!(resume_before(&messages, Uuid::new_v4()), None);
    }

    #[tokio::test]
    async fn notebook_wait_is_not_model_inference() {
        let temp = tempfile::tempdir().unwrap();
        let notify = Arc::new(tokio::sync::Notify::new());
        let notebook = rho_notebook::Notebook::new(
            rho_tool_shell::ShellTools::in_directory(
                temp.path().to_str().unwrap().into(),
                Default::default(),
            ),
            Vec::new(),
            Arc::clone(&notify),
            None,
        )
        .await
        .unwrap();
        let mut python = python_host::PythonHost::new(notebook, notify);
        let before = claude_status(&InferenceState::Responding, Some(&python), false, false, 0);
        assert_eq!(before.runtime.inference, InferenceState::Responding);
        assert!(
            python
                .exec(
                    "request".into(),
                    serde_json::json!(1),
                    "call-1".try_into().unwrap(),
                    "print(1)".into(),
                    rho_agent_types::UnixMs::now(),
                )
                .is_none()
        );
        let waiting = claude_status(&InferenceState::Responding, Some(&python), true, false, 0);
        assert_eq!(waiting.runtime.inference, InferenceState::Idle);
        assert!(waiting.runtime.awaiting_human);
        python.shutdown().await.unwrap();
    }

    #[test]
    fn rewrites_claude_prompt_without_replacing_bind_source() {
        let mut path = None;
        let first =
            write_generated_source(&mut path, "rho-claude-prompt-", ".md", "ultra").unwrap();
        let second = write_generated_source(&mut path, "rho-claude-prompt-", ".md", "alt").unwrap();

        assert_eq!(second, first);
        assert_eq!(std::fs::read_to_string(first).unwrap(), "alt");
    }
}
