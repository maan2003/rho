//! Mail state that is deliberately not in the chat log.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::Context as _;
use rho_agent_types::{
    Activity, Address, AgentId, ContentPart, Doing, FLASH_LIFETIME, Message, MessageId,
    MessageVersion, ModelTrouble, Revision, Role, Stop, ThreadWork, UnixMs, Voice, WorksetId,
};
use rho_chat::protocol::{MockCause, MockEvent};
use tokio::sync::watch;

use super::AgentPool;
use crate::ipc::protocol::Control;
use crate::record::{Event, Record};
use crate::store::{
    LabelRead as _, LastTurn, MailRead as _, MailWrite as _, NewMessage, PeerRead as _,
    PeerWrite as _, StoreRead as _, StoreWrite as _, TurnEnd,
};
use crate::{InferenceState, RuntimeState};

#[derive(Default)]
pub(super) struct Mail {
    work_changed: watch::Sender<()>,
    /// Each retrying agent's alarm at the instant it turns stuck, when no
    /// status comes to say so.
    stuck_alarms: Mutex<HashMap<AgentId, tokio::task::JoinHandle<()>>>,
    /// How many events each island's script sent before the reader acted,
    /// in the run that sent the most: a window runs the script afresh on
    /// every visit, so one that sends as it loads sends those again.
    /// Forgotten when the host restarts, which lets each through once more.
    unprompted: Mutex<HashMap<(MessageId, rho_agent_types::ChatSeq), u32>>,
}

impl Mail {
    /// Whether the agent should hear an event its island sent for `cause`:
    /// the reader's always; the script's alone only past what an earlier
    /// run of `island` sent.
    fn hears(&self, island: MessageVersion, cause: MockCause) -> bool {
        let MockCause::Script { nth } = cause else {
            return true;
        };
        let mut unprompted = self.unprompted.lock().expect("poison");
        let sent = unprompted
            .entry((island.message, island.version))
            .or_default();
        if nth < *sent {
            return false;
        }
        *sent = nth + 1;
        true
    }
}

impl AgentPool {
    pub(super) fn revise_agent_words(
        self: &Arc<Self>,
        mut write: rho_db::WriteTxn,
        workset: rho_agent_types::WorksetId,
        at: UnixMs,
        agent: AgentId,
        message: MessageId,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<()> {
        let before = write.mail_version(message);
        write.edit(at, agent, message, content)?;
        let version = write.mail_version(message);
        if version != before {
            write.append(
                workset,
                &Record {
                    at,
                    event: Event::MailWritten {
                        agent,
                        message,
                        version,
                    },
                },
            )?;
            write.commit();
        }
        Ok(())
    }

    pub(super) fn write_start_failure(
        &self,
        write: &mut rho_db::WriteTxn,
        origin: MessageId,
        text: String,
    ) -> anyhow::Result<()> {
        let thread = {
            let read = self.db.read();
            let mail = read
                .message(origin)
                .ok_or_else(|| anyhow::anyhow!("no mail #{}", origin.0.0))?;
            read.mail_thread(&mail)
        };
        write.post(
            UnixMs::now(),
            Some(thread),
            NewMessage {
                from: Address::StartFailed,
                voice: Voice::Message,
                content: vec![ContentPart::Text { text }],
            },
            None,
        )?;
        Ok(())
    }

    /// A `failed` stop of `agent` in `thread`, for a failure the agent did
    /// not get to say itself: it could not load.
    /// It is one stop for each `since`, the moment the failure began.
    pub(super) async fn post_failed(
        &self,
        agent: AgentId,
        thread: MessageId,
        since: UnixMs,
        reason: &str,
    ) {
        let sender = Address::System {
            agent,
            stop: Stop::Failed,
            since,
        };
        let body = StopTail::default().body(Stop::Failed, reason, false);
        let mut write = self.db.write().await;
        match write.post_stop(UnixMs::now(), thread, sender, body) {
            Ok(Some(_)) => write.commit(),
            Ok(None) => {}
            Err(error) => eprintln!(
                "rho-agent: post the failure of {}: {reason}: {error:#}",
                agent.encoded()
            ),
        }
    }

    /// The thread `agent` works in now ([`thread_for`]).
    pub fn thread_of_agent(&self, agent: AgentId) -> Option<MessageId> {
        thread_for(&self.db.read(), agent)
    }

    /// The agents still on the host that read what is posted under
    /// `parent`: a reply there reaches them, and one with none is refused
    /// ([`AgentPool::post_user`]).
    pub fn readers(&self, parent: MessageId) -> Vec<AgentId> {
        let read = self.db.read();
        read.members_under(Some(parent))
            .into_iter()
            .filter(|agent| read.agent(*agent).is_some())
            .collect()
    }

    pub fn watch_thread_work(&self) -> watch::Receiver<()> {
        self.mail.work_changed.subscribe()
    }

    /// What the agents of each thread do now, read from what each does and
    /// why it failed: a cause outside the work, a model out of reach or an
    /// empty Claude allowance, is said here and posts no stop mail.
    pub async fn thread_work(&self) -> Vec<(MessageId, ThreadWork)> {
        let at = UnixMs::now();
        let doing = self.doing.lock().expect("poison").clone();
        let outside = {
            let agents = self.agents.lock().await;
            doing
                .iter()
                .filter(|(_, doing)| doing.activity == Activity::Failed)
                .filter_map(|(agent, _)| {
                    let status = agents.get(agent)?.status_cell().borrow();
                    let InferenceState::Failed { error, .. } = &status.runtime.inference else {
                        return None;
                    };
                    Some((*agent, Outside::of(error)?))
                })
                .collect()
        };
        let read = self.db.read();
        let turns = read
            .agents()
            .into_iter()
            .filter_map(|(agent, head)| Some((agent, head.last_turn?)))
            .collect();
        let starting: Vec<MessageId> = read
            .running_starts()
            .into_iter()
            .map(|start| start.thread)
            .collect();
        work_of_threads(
            at,
            &doing,
            &outside,
            &turns,
            &starting,
            |agent| thread_for(&read, agent),
            |agent| {
                read.agent(agent)
                    .map(|head| head.spec.runtime.provider().name())
            },
        )
    }

    pub(crate) fn thread_work_changed(&self) {
        self.mail.work_changed.send_replace(());
    }

    /// The thread the sender works in: the one it was started from, else
    /// the first it joined. Children and advisors inherit their spawner's.
    pub(super) fn own_thread(&self, mut agent: AgentId) -> Option<MessageId> {
        let read = self.db.read();
        let mut seen = std::collections::HashSet::new();
        while seen.insert(agent) {
            if let Some(thread) = origin(&read, agent)
                .map(|mail| mail.id)
                .or_else(|| read.first_thread(agent))
                .and_then(|id| read.root_of(id))
                // An anchor the move from projects deleted is no thread.
                .filter(|root| {
                    read.message(*root).is_some_and(|root| {
                        root.voice == Voice::Message && root.revision != Revision::Deleted
                    })
                })
            {
                return Some(thread);
            }
            let head = read.agent(agent)?;
            let parent = head
                .spec
                .props
                .get("parent")
                .or_else(|| head.spec.props.get("started_by"))?;
            agent = rho_agent_types::parse_full_handle(parent)?;
        }
        None
    }

    /// An agent's message to the user in `thread`: one live message per
    /// agent since the user last wrote there, which the agent edits.
    pub(super) async fn send_chat_message(
        self: &Arc<Self>,
        workset: WorksetId,
        sender: AgentId,
        thread: MessageId,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<MessageId> {
        self.own_agent(workset, sender)?;
        let mut write = self.db.write().await;
        let at = UnixMs::now();
        if let Some(live) = write.live_project_mail(thread, sender) {
            anyhow::bail!(
                "chat.send refused: you already sent message #{} since the user's last message in this thread. Use chat.edit({}, text), or use kind=\"flash\" for anything that does not need the user.",
                live.0.0,
                live.0.0,
            );
        }
        let id = write.post(
            at,
            Some(thread),
            NewMessage {
                from: Address::Agent(sender),
                voice: Voice::Message,
                content,
            },
            None,
        )?;
        record_agent_post(&mut write, workset, at, sender, id)?;
        write.commit();
        Ok(id)
    }

    /// One agent's words to another: host-only peer mail, delivered to
    /// `to` as a tool input and never posted to the chat log, so no client
    /// sees it. It reads as from the sender's own thread, else the
    /// receiver's, so the receiver knows where the work is.
    pub(super) async fn message_agent(
        self: &Arc<Self>,
        workset: WorksetId,
        sender: AgentId,
        to: AgentId,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<MessageId> {
        self.own_agent(workset, sender)?;
        let target = self.workset_of(to)?;
        anyhow::ensure!(sender != to, "cannot message yourself");
        let thread = self.own_thread(sender).or_else(|| self.own_thread(to));
        let mut write = self.db.write().await;
        let id = write.post_peer(UnixMs::now(), sender, to, thread, content)?;
        write.commit();
        // The sender's own process delivers it already; another workset's
        // policy needs its process started.
        if target != workset {
            self.wake_workset(target);
        }
        Ok(id)
    }

    /// What an agent's `chat.Mock` island sent back: input for the agent
    /// that wrote the island, and for no other. Nothing is written to the
    /// chat, so the thread's card stays as it was (`chat.Mock`: an island
    /// event settles nothing). What its script sent on its own that an
    /// earlier run of it already sent is dropped ([`Mail::hears`]).
    pub async fn mock_event(self: &Arc<Self>, event: MockEvent) -> anyhow::Result<()> {
        let (author, text) = mock_input(&self.db.read(), &event)?;
        if !self.mail.hears(event.island, event.cause) {
            return Ok(());
        }
        let (_, client, _) = self.load(author).await?;
        client
            .control(Control::Input {
                content: vec![ContentPart::Text { text }],
                // A script wrote it, not the user's hand (`DECISION-roles`).
                role: Role::Tool,
                message: None,
            })
            .await
    }

    pub(super) async fn send_flash(
        self: &Arc<Self>,
        workset: WorksetId,
        sender: AgentId,
        thread: MessageId,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<MessageId> {
        self.own_agent(workset, sender)?;
        let mut write = self.db.write().await;
        let at = UnixMs::now();
        let id = write.post_flash(at, thread, sender, content)?;
        record_agent_post(&mut write, workset, at, sender, id)?;
        write.commit();
        self.schedule_flash_expiry(id, at + FLASH_LIFETIME);
        Ok(id)
    }

    pub(super) async fn restore_flash_expiry(self: &Arc<Self>) {
        let deadlines = self.db.read().flash_deadlines();
        let now = UnixMs::now();
        let (ready, after): (Vec<_>, Vec<_>) = deadlines
            .into_iter()
            .partition(|(_, deadline)| *deadline <= now);
        if !ready.is_empty() {
            let mut write = self.db.write().await;
            let mut changed = false;
            for (id, _) in ready {
                changed |= write.expire_flash(now, id);
            }
            if changed {
                write.commit();
            }
        }
        for (id, deadline) in after {
            self.schedule_flash_expiry(id, deadline);
        }
    }

    fn schedule_flash_expiry(self: &Arc<Self>, id: MessageId, deadline: UnixMs) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let left = deadline.0.saturating_sub(UnixMs::now().0);
                if left != 0 {
                    tokio::time::sleep(Duration::from_millis(left)).await;
                    continue;
                }
                let Some(pool) = weak.upgrade() else { return };
                let mut write = pool.db.write().await;
                if write.expire_flash(UnixMs::now(), id) {
                    write.commit();
                }
                // If it is still the newest, the next post checks it.
                return;
            }
        });
    }

    /// What the agent now does, as it changed: a stop of the work's own
    /// posts its mail. A retry streak turns stuck, and later an outage,
    /// with no status to say so, so an alarm at each instant tells the
    /// thread's work it moved.
    pub(super) fn observe_stop(
        self: &Arc<Self>,
        agent: AgentId,
        doing: Doing,
        runtime: &RuntimeState,
    ) {
        // Stuck is read off the existing Doing clock, not a second
        // definition of it. There is only one pending alarm per agent.
        let mut alarms = self.mail.stuck_alarms.lock().expect("poison");
        if let Some(alarm) = alarms.remove(&agent) {
            alarm.abort();
        }
        let now = UnixMs::now();
        let weak = Arc::downgrade(self);
        if let Some((stop, reason)) = stop_mail(doing, runtime, now) {
            tokio::spawn(send_stop(weak, agent, doing, stop, reason));
            return;
        }
        let deadlines: Vec<UnixMs> = [doing.stuck_at(), doing.outage_at()]
            .into_iter()
            .flatten()
            .filter(|deadline| *deadline > now)
            .collect();
        if deadlines.is_empty() {
            return;
        }
        let alarm = tokio::spawn(async move {
            let count = deadlines.len();
            for (at, deadline) in deadlines.into_iter().enumerate() {
                let wait = deadline.0.saturating_sub(UnixMs::now().0);
                tokio::time::sleep(Duration::from_millis(wait)).await;
                let Some(pool) = weak.upgrade() else { return };
                let mut alarms = pool.mail.stuck_alarms.lock().expect("poison");
                // A newer status replaced this alarm; never remove its one.
                if pool.doing.lock().expect("poison").get(&agent) != Some(&doing) {
                    return;
                }
                if at + 1 == count {
                    alarms.remove(&agent);
                }
                pool.thread_work_changed();
            }
        });
        alarms.insert(agent, alarm);
    }
}

/// What failed an agent from outside its work, as its failure says: the
/// Claude account whose allowance ran empty, or what kept the model from
/// answering. It posts no stop mail; the thread's work says it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Outside {
    Allowance(String),
    Model(ModelTrouble),
}

impl Outside {
    fn of(error: &str) -> Option<Self> {
        if let Some(account) = crate::worker::claude::empty_allowance_account(error) {
            return Some(Self::Allowance(account.to_owned()));
        }
        crate::inference::trouble_of(error).map(Self::Model)
    }
}

/// The stop mail of what an agent now does, and its reason: a failure or
/// loss of the work's own. A cause outside the work ([`Outside`]), or a
/// model out of reach, posts none; the thread's work says it
/// ([`work_of_threads`]).
fn stop_mail(doing: Doing, runtime: &RuntimeState, now: UnixMs) -> Option<(Stop, String)> {
    let stop = doing.stop(now)?;
    let reason = match (stop, &runtime.inference) {
        (Stop::Failed, InferenceState::Failed { error, .. }) if Outside::of(error).is_none() => {
            error
        }
        (Stop::Lost, InferenceState::Lost { error, .. }) => error,
        _ => return None,
    };
    Some((stop, reason.clone()))
}

/// What each thread's agents do, from what each agent does (`doing`), what
/// failed each from outside its work (`outside`), whose model each runs on
/// (`provider_of`), each one's newest turn or end by the user (`turns`),
/// and the threads whose start runs (`starting`), which are at work as
/// their agent is made, a clone and all. A retry streak is stuck from
/// [`rho_agent_types::STUCK_AFTER`] and an outage from
/// [`rho_agent_types::OUTAGE_AFTER`]. Of two agents in one thread, one
/// that waits on an allowance says it, then one that is stuck, then one at
/// work: what holds the work up shows, though another agent works on.
/// Else the thread says what ended its work before its time, the user or
/// the host going down, when that is the newest in it: a turn any agent
/// there takes after it is newer.
fn work_of_threads<'a>(
    now: UnixMs,
    doing: &HashMap<AgentId, Doing>,
    outside: &HashMap<AgentId, Outside>,
    turns: &BTreeMap<AgentId, LastTurn>,
    starting: &[MessageId],
    thread_of: impl Fn(AgentId) -> Option<MessageId>,
    provider_of: impl Fn(AgentId) -> Option<&'a str>,
) -> Vec<(MessageId, ThreadWork)> {
    fn rank(work: &ThreadWork) -> (u8, Option<std::cmp::Reverse<(UnixMs, &str)>>) {
        match work {
            ThreadWork::CancelledByYou => (0, None),
            ThreadWork::StoppedByYou => (1, None),
            ThreadWork::Interrupted { .. } => (2, None),
            ThreadWork::Working => (3, None),
            ThreadWork::Stuck { since, .. } => (4, Some(std::cmp::Reverse((*since, "")))),
            // The one that has waited longest, so the thread says one.
            ThreadWork::AllowanceEmpty { account, since } => {
                (5, Some(std::cmp::Reverse((*since, account.as_str()))))
            }
        }
    }
    let mut work: BTreeMap<MessageId, ThreadWork> = BTreeMap::new();
    let mut say = |thread: MessageId, said: ThreadWork| match work.get(&thread) {
        Some(held) if rank(held) >= rank(&said) => {}
        _ => {
            work.insert(thread, said);
        }
    };
    let mut newest: BTreeMap<MessageId, LastTurn> = BTreeMap::new();
    for (&agent, &turn) in turns {
        if let Some(thread) = thread_of(agent) {
            let held = newest.entry(thread).or_insert(turn);
            if turn.at > held.at {
                *held = turn;
            }
        }
    }
    for (thread, turn) in newest {
        match turn.ended {
            Some(TurnEnd::Stopped) => say(thread, ThreadWork::StoppedByYou),
            Some(TurnEnd::Cancelled) => say(thread, ThreadWork::CancelledByYou),
            Some(TurnEnd::Interrupted) => say(thread, ThreadWork::Interrupted { since: turn.at }),
            None => {}
        }
    }
    for &thread in starting {
        say(thread, ThreadWork::Working);
    }
    for (&agent, &doing) in doing {
        let stuck = |trouble| ThreadWork::Stuck {
            provider: provider_of(agent).unwrap_or("model").to_owned(),
            trouble,
            since: doing.since,
        };
        let said = if is_working(doing, now) {
            ThreadWork::Working
        } else if doing.stop(now) == Some(Stop::Stuck) {
            match doing.outage_at().is_some_and(|outage| now >= outage) {
                true => stuck(ModelTrouble::Outage),
                false => stuck(ModelTrouble::Unreachable),
            }
        } else if let Some(outside) = outside.get(&agent) {
            match outside {
                Outside::Allowance(account) => ThreadWork::AllowanceEmpty {
                    account: account.clone(),
                    since: doing.since,
                },
                Outside::Model(trouble) => stuck(*trouble),
            }
        } else {
            continue;
        };
        let Some(thread) = thread_of(agent) else {
            continue;
        };
        say(thread, said);
    }
    work.into_iter().collect()
}

pub(super) fn record_agent_post(
    write: &mut rho_db::WriteTxn,
    workset: WorksetId,
    at: UnixMs,
    agent: AgentId,
    message: MessageId,
) -> anyhow::Result<()> {
    let version = write.mail_version(message);
    write.append(
        workset,
        &Record {
            at,
            event: Event::MailWritten {
                agent,
                message,
                version,
            },
        },
    )?;
    Ok(())
}

/// Who a mock event is for, and what it reads as: the agent that wrote the
/// island's message to the user, while those words are still the
/// message's and hold an island. A message of the user's or of rho's holds
/// no island that talks back, and a message with no island sends no
/// event, so a caller cannot put words in an agent's input in the name of
/// a message that never ran a mock.
fn mock_input(read: &rho_db::ReadTxn, event: &MockEvent) -> anyhow::Result<(AgentId, String)> {
    // Each refusal reaches the user as an echo (`mock: not sent · …`), so
    // it names the mock's message by what it is to them, not by its id.
    let id = event.island.message;
    let message = read.message(id).context("its message is gone")?;
    let Address::Agent(author) = message.from else {
        anyhow::bail!("its message is not an agent's: the mock is read-only");
    };
    anyhow::ensure!(
        matches!(message.voice, Voice::Message | Voice::Flash),
        "its message is not to you"
    );
    anyhow::ensure!(
        !matches!(
            message.revision,
            Revision::Deleted | Revision::TakenBack { .. }
        ),
        "its message was taken back"
    );
    anyhow::ensure!(
        message.version().0 == event.island.version,
        "its message changed since the mock ran"
    );
    anyhow::ensure!(
        rho_chat::markdown::has_island(&message.text()),
        "its message holds no mock"
    );
    anyhow::ensure!(read.agent(author).is_some(), "its agent is gone");
    let thread = read.mail_thread(&message);
    let text = format!(
        "[#{} mock event from your message #{}. Your mock's script sent it; it is no reply, \
         and the message still waits for the user.]\n{}",
        thread.0.0,
        id.0.0,
        event.payload.as_str()
    );
    Ok((author, text))
}

fn is_working(doing: Doing, now: UnixMs) -> bool {
    match doing.activity {
        Activity::Working => true,
        Activity::Retrying => doing.stop(now).is_none(),
        _ => false,
    }
}

/// The thread `agent` works in now: that of the newest message a request
/// carried to it, or the one a peer's message came from, else of its
/// origin, else the first it joined.
pub(super) fn thread_for(read: &rho_db::ReadTxn, agent: AgentId) -> Option<MessageId> {
    let head = read.agent(agent)?;
    let delivered = MessageId(head.delivered);
    match read.message(delivered) {
        Some(mail) => Some(read.mail_thread(&mail)),
        None => read.peer_message(delivered).and_then(|mail| mail.parent),
    }
    .or_else(|| origin(read, agent).map(|mail| read.mail_thread(&mail)))
    .or_else(|| read.first_thread(agent))
}

fn origin(read: &rho_db::ReadTxn, agent: AgentId) -> Option<Message> {
    let head = read.agent(agent)?;
    let origin = super::origin_message(head.spec.props.get("origin")?).ok()?;
    read.message(origin)
}

async fn send_stop(
    weak: Weak<AgentPool>,
    agent: AgentId,
    doing: Doing,
    stop: Stop,
    reason: String,
) {
    let Some(pool) = weak.upgrade() else { return };
    let (workset, thread, body) = {
        let read = pool.db.read();
        let Some(head) = read.agent(agent) else {
            return;
        };
        // The thread it works in now, as its work says there.
        let Some(thread) = thread_for(&read, agent) else {
            return;
        };
        let failed_to_start = head
            .startup_failure
            .is_some_and(|failure| failure.since == doing.since);
        let body = stop_body(&read, agent, stop, &reason, failed_to_start);
        (head.workset, thread, body)
    };
    let mut write = pool.db.write().await;
    let sender = Address::System {
        agent,
        stop,
        since: doing.since,
    };
    let at = UnixMs::now();
    let result = write
        .post_stop(at, thread, sender, body)
        .and_then(|message| {
            if let Some(message) = message {
                write.append(
                    workset,
                    &Record {
                        at,
                        event: Event::MailWritten {
                            agent,
                            message,
                            version: Some(message.0),
                        },
                    },
                )?;
            }
            Ok(message)
        });
    match result {
        Ok(Some(_)) => write.commit(),
        Ok(None) => {}
        Err(error) => eprintln!("rho-agent: post stop of {}: {error:#}", agent.encoded()),
    }
}

fn stop_body(
    read: &rho_db::ReadTxn,
    agent: AgentId,
    stop: Stop,
    reason: &str,
    failed_to_start: bool,
) -> String {
    let mut tail = StopTail::default();
    for (_, row) in read.agent_log_before(agent, rho_agent_types::Wpos(u64::MAX), 32) {
        let fragments = match row.event {
            Event::Request { output, inputs, .. } => inputs
                .iter()
                .map(|input| rho_agent_types::content_text(&input.content))
                .chain(std::iter::once(rho_agent_types::content_text(&output)))
                .collect(),
            Event::Step { prose, exec, .. } => [Some(prose), exec].into_iter().flatten().collect(),
            Event::ClaudeReply { text, .. } => vec![text],
            Event::Failed { partial, error, .. } => vec![partial, error.into_owned()],
            Event::Notice { notice, .. } => match notice {
                crate::entry::Notice::Error(error) | crate::entry::Notice::Stopped(error) => {
                    vec![error]
                }
                crate::entry::Notice::StartupFailed(failure) => vec![failure.error],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        for line in fragments
            .iter()
            .rev()
            .flat_map(|fragment| fragment.lines().rev())
        {
            if !tail.push(line) {
                return tail.body(stop, reason, failed_to_start);
            }
        }
    }
    tail.body(stop, reason, failed_to_start)
}

/// Only the stop mail is abbreviated; the transcript keeps the exact errors.
#[derive(Default)]
struct StopTail(Vec<(String, usize)>);

impl StopTail {
    /// Reads newest to oldest. Count a whole run even at the five-line limit.
    fn push(&mut self, line: &str) -> bool {
        const MAX_LINES: usize = 5;
        let line = line.trim();
        if line.is_empty() {
            return true;
        }
        if let Some((last, count)) = self.0.last_mut()
            && last == line
        {
            *count += 1;
        } else if self.0.len() < MAX_LINES {
            self.0.push((line.to_owned(), 1));
        } else {
            return false;
        }
        true
    }

    fn body(self, stop: Stop, reason: &str, failed_to_start: bool) -> String {
        let reason = rho_agent_types::one_line(reason);
        let mut occurrences = 0;
        let mut evidence = Vec::new();
        for (line, count) in self.0.into_iter().rev() {
            if rho_agent_types::one_line(&line) == reason {
                occurrences += count;
            } else {
                evidence.push(stop_line(&line, count));
            }
        }
        let reason = stop_line(&reason, occurrences);
        let mut body = format!("{} · {reason}", stop.word());
        if failed_to_start {
            body.push_str("\n\nThis agent cannot start. Reply to retry, change its runtime, or start another agent.");
        }
        if !evidence.is_empty() {
            body.push_str("\n\nLast transcript lines:");
            for line in evidence {
                body.push_str("\n    ");
                body.push_str(&line);
            }
        }
        body
    }
}

fn stop_line(line: &str, count: usize) -> String {
    const MAX_CHARS: usize = 240;
    let mut cleaned = String::new();
    for word in line.split_whitespace() {
        if !cleaned.is_empty() {
            cleaned.push(' ');
        }
        let bare = word.trim_start_matches(['\'', '"', '`', '(', '[', '{']);
        if let Some(path) = bare.strip_prefix('/')
            && !path.starts_with('/')
        {
            let end = bare.trim_end_matches(['\'', '"', '`', ')', ']', '}', ':', ',', ';', '.']);
            cleaned.push_str(&word[..word.len() - bare.len()]);
            cleaned.push_str("‹host path›");
            cleaned.push_str(&bare[end.len()..]);
        } else {
            cleaned.push_str(word);
        }
    }
    let mut line = cleaned.chars().take(MAX_CHARS).collect::<String>();
    if count > 1 {
        line.push_str(&format!(" ×{count}"));
    }
    line
}

#[cfg(test)]
mod tests {

    use super::*;

    /// A mock event goes to the agent whose message holds the island, in
    /// that message's thread, whatever the payload says; a message that is
    /// not an agent's to the user, or no longer the words the island ran
    /// in, takes none. Resolving it only reads: the chat log, which the
    /// thread's card comes from, does not move.
    #[tokio::test]
    async fn a_mock_event_reaches_only_the_agent_that_wrote_its_message() {
        use rho_agent_types::{AgentIdDomain, ChatSeq, MessageVersion, WorksetKind};
        use rho_chat::protocol::MockPayload;

        use crate::store::MailRead as _;

        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(dir.path().join("db"));
        let agent = |n| AgentId::from_counter(n, &AgentIdDomain(7)).unwrap();
        let (a, b, gone) = (agent(1), agent(2), agent(3));
        let said = |from, voice, text: &str| NewMessage {
            from,
            voice,
            content: vec![ContentPart::Text { text: text.into() }],
        };
        let mock =
            |words: &str| format!("{words}\n\n```jsx\nexport default <button>go</button>;\n```\n");
        let at = UnixMs(20);
        let mut write = db.write().await;
        write.init_store_tables();
        let workset = WorksetId([1; 6]);
        write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, "setup()".into());
        for agent in [a, b] {
            let spec = crate::record::AgentSpec {
                runtime: crate::record::Runtime::Native {
                    model: crate::inference::config::InferenceModel::Sol,
                    profile: crate::inference::config::InferenceProfile {
                        effort: crate::inference::config::ReasoningEffort::High,
                        fast_mode: false,
                    },
                    cache_key: crate::inference::PromptCacheKey::generate(),
                },
                props: Default::default(),
            };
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
        let project = write
            .post(at, None, said(Address::User, Voice::Message, "rho"), None)
            .unwrap();
        let thread = write
            .post(
                at,
                Some(project),
                said(Address::User, Voice::Message, "Fix it"),
                None,
            )
            .unwrap();
        let other = write
            .post(
                at,
                Some(project),
                said(Address::User, Voice::Message, "Other"),
                None,
            )
            .unwrap();
        let from_a = write
            .post(
                at,
                Some(thread),
                said(Address::Agent(a), Voice::Message, &mock("Pick one")),
                None,
            )
            .unwrap();
        let from_b = write
            .post(
                at,
                Some(other),
                said(Address::Agent(b), Voice::Message, &mock("Or this")),
                None,
            )
            .unwrap();
        let mine = write
            .post(
                at,
                Some(thread),
                said(Address::User, Voice::Message, &mock("my mock")),
                None,
            )
            .unwrap();
        let to_b = write
            .post(
                at,
                Some(thread),
                said(Address::Agent(a), Voice::ToAgent(b), &mock("psst")),
                None,
            )
            .unwrap();
        let orphan = write
            .post(
                at,
                Some(thread),
                said(Address::Agent(gone), Voice::Message, &mock("old")),
                None,
            )
            .unwrap();
        let edited = write
            .post(
                at,
                Some(thread),
                said(Address::Agent(a), Voice::Message, &mock("v1")),
                None,
            )
            .unwrap();
        let before_edit = write.mail_version(edited).unwrap();
        // An agent's message that shows `jsx` as code, or none, ran no
        // mock: an event in its name is a forgery.
        let plain = write
            .post(
                at,
                Some(thread),
                said(
                    Address::Agent(a),
                    Voice::Message,
                    "Done. <button>go</button>\n\n```html\n<b>code</b>\n```\n\n- ```jsx\n  <b>nested</b>\n  ```",
                ),
                None,
            )
            .unwrap();
        write
            .edit(
                at,
                a,
                edited,
                said(Address::Agent(a), Voice::Message, &mock("v2")).content,
            )
            .unwrap();
        write.commit();

        let read = db.read();
        let head = read.mail_head();
        let event = |message: MessageId| MockEvent {
            island: MessageVersion {
                message,
                version: read.message(message).unwrap().version().0,
            },
            // The payload names another thread and agent; they are data.
            payload: MockPayload::parse(&format!(
                r#"{{"thread":{},"agent":"{}"}}"#,
                other.0.0,
                b.encoded()
            ))
            .unwrap(),
            cause: MockCause::Reader,
        };

        let (to, text) = mock_input(&read, &event(from_a)).unwrap();
        assert_eq!(to, a);
        assert!(
            text.starts_with(&format!(
                "[#{} mock event from your message #{}.",
                thread.0.0, from_a.0.0
            )),
            "{text}"
        );
        assert!(text.ends_with(event(from_a).payload.as_str()), "{text}");
        assert_eq!(mock_input(&read, &event(from_b)).unwrap().0, b);
        assert!(
            mock_input(&read, &event(from_b))
                .unwrap()
                .1
                .starts_with(&format!("[#{} ", other.0.0))
        );

        for (refused, why) in [
            (
                event(mine),
                "its message is not an agent's: the mock is read-only",
            ),
            (event(to_b), "its message is not to you"),
            (event(orphan), "its agent is gone"),
            (event(plain), "its message holds no mock"),
            (
                MockEvent {
                    island: MessageVersion {
                        message: edited,
                        version: before_edit,
                    },
                    ..event(edited)
                },
                "its message changed since the mock ran",
            ),
            (
                MockEvent {
                    island: MessageVersion {
                        message: MessageId(ChatSeq(999)),
                        version: ChatSeq(999),
                    },
                    ..event(from_a)
                },
                "its message is gone",
            ),
        ] {
            // The user reads it in an echo: the whole of it, no id.
            let error = format!("{:#}", mock_input(&read, &refused).unwrap_err());
            assert_eq!(error, why);
        }
        assert_eq!(mock_input(&read, &event(edited)).unwrap().0, a);
        assert_eq!(read.mail_head(), head, "nothing is written to the chat");
    }

    /// A script that sends as it loads sends the same events on every
    /// visit: the agent hears each only from the first run that sent it
    /// that far, and the reader's events every time, from any island.
    #[test]
    fn a_mock_s_own_events_reach_the_agent_once_and_the_reader_s_always() {
        use rho_agent_types::ChatSeq;
        let mail = Mail::default();
        let island = |version| MessageVersion {
            message: MessageId(ChatSeq(4)),
            version: ChatSeq(version),
        };
        let script = |nth| MockCause::Script { nth };
        // The first visit sends two on load.
        assert!(mail.hears(island(1), script(0)));
        assert!(mail.hears(island(1), script(1)));
        // The second sends them again, and a third the first run did not.
        assert!(!mail.hears(island(1), script(0)));
        assert!(!mail.hears(island(1), script(1)));
        assert!(mail.hears(island(1), script(2)));
        assert!(!mail.hears(island(1), script(2)));
        // The reader's click is heard each time.
        assert!(mail.hears(island(1), MockCause::Reader));
        assert!(mail.hears(island(1), MockCause::Reader));
        // The message edited is another island, its script heard afresh.
        assert!(mail.hears(island(2), script(0)));
    }

    #[test]
    fn stop_mail_folds_the_whole_run_and_does_not_repeat_its_reason() {
        let mut tail = StopTail::default();
        for line in [
            "cargo exited 101",
            "cargo exited 101",
            "compiling src/clock.rs",
            "read /tmp/private/clock.rs: denied",
            "read /tmp/private/clock.rs: denied",
            "read /tmp/private/clock.rs: denied",
            "see https://example.invalid/log",
            "test started",
            "test started",
        ] {
            assert!(tail.push(line));
        }
        assert!(!tail.push("too old"));
        assert_eq!(
            tail.body(Stop::Failed, "cargo exited 101", false),
            "failed · cargo exited 101 ×2\n\nLast transcript lines:\n    test started ×2\n    see https://example.invalid/log\n    read ‹host path›: denied ×3\n    compiling src/clock.rs"
        );
    }

    fn failed(error: &str) -> RuntimeState {
        RuntimeState {
            inference: InferenceState::Failed {
                error: error.into(),
                since: Some(UnixMs(10)),
            },
            ..RuntimeState::default()
        }
    }

    /// A failure of the work's own, and a lost agent, post their stop
    /// mail; a model out of reach and an empty Claude allowance post none.
    #[test]
    fn only_a_stop_of_the_works_own_posts_mail() {
        let at = |activity| Doing {
            activity,
            since: UnixMs(10),
        };
        let past_stuck = UnixMs(10) + rho_agent_types::STUCK_AFTER;
        let retrying = RuntimeState {
            inference: InferenceState::Retrying {
                at: UnixMs(10),
                error: "connection refused".into(),
                since: UnixMs(10),
            },
            ..RuntimeState::default()
        };
        assert_eq!(
            stop_mail(at(Activity::Retrying), &retrying, past_stuck),
            None,
            "stuck"
        );
        assert_eq!(
            stop_mail(
                at(Activity::Failed),
                &failed("claude/work allowance empty · resets 5:30pm (UTC)"),
                past_stuck
            ),
            None,
            "an empty allowance"
        );
        for (trouble, error) in [
            (ModelTrouble::Key, "401 Unauthorized"),
            (ModelTrouble::Model, "404 no such model"),
            (ModelTrouble::Outage, "Provider retry window exhausted: 503"),
        ] {
            let error = crate::inference::failed_for(trouble, error);
            assert_eq!(
                stop_mail(at(Activity::Failed), &failed(&error), UnixMs(11)),
                None,
                "{error}"
            );
        }
        assert_eq!(
            stop_mail(
                at(Activity::Failed),
                &failed("cargo exited 101"),
                UnixMs(11)
            ),
            Some((Stop::Failed, "cargo exited 101".to_owned()))
        );
        let lost = RuntimeState {
            inference: InferenceState::Lost {
                error: "worker exited".into(),
                since: None,
            },
            ..RuntimeState::default()
        };
        assert_eq!(
            stop_mail(at(Activity::Lost), &lost, UnixMs(11)),
            Some((Stop::Lost, "worker exited".to_owned()))
        );
    }

    /// Each thread says what its agents do: stuck once a retry streak
    /// passes its deadline, on whose model and why, an outage once it has
    /// lasted half an hour, refused for its key or model, waiting on the
    /// account an empty allowance failed it on, and nothing for a failure
    /// of the work's own, which its stop mail says. One agent at work in a
    /// thread outweighs another that waits, and one held up, stuck or on
    /// an allowance, outweighs one at work; a thread whose start runs is
    /// at work; a thread the user stopped says what an agent there does
    /// since, else that the user stopped it, or cancelled its request,
    /// though the agent is not loaded, as after a restart, until any agent
    /// there takes a turn after that; a turn the host lost going down
    /// says so the same way.
    #[test]
    fn each_thread_says_what_its_agents_do() {
        use rho_agent_types::{AgentIdDomain, ChatSeq, OUTAGE_AFTER};
        let agent = |n| AgentId::from_counter(n, &AgentIdDomain(0)).unwrap();
        let thread = |n| MessageId(ChatSeq(n));
        // Every time is after an outage's worth of clock, so one can have
        // lasted that long.
        let base = OUTAGE_AFTER.as_millis() as u64;
        let doing = |activity, since| Doing {
            activity,
            since: UnixMs(since),
        };
        let now = UnixMs(base + 1_000) + rho_agent_types::STUCK_AFTER;
        // Agent n works in thread n, but 5 and 6 share thread 5, 13 and
        // 14 thread 13, 15 and 16 thread 15, 19 and 21 thread 19, and 17
        // is 2's.
        let thread_of = |agent_id: AgentId| {
            (1..=21).find(|n| agent(*n) == agent_id).map(|n| {
                thread(match n {
                    6 => 5,
                    14 => 13,
                    16 => 15,
                    17 => 2,
                    21 => 19,
                    n => n,
                })
            })
        };
        let provider_of = |agent_id: AgentId| match agent_id == agent(9) {
            true => Some("gemini"),
            false => Some("gpt"),
        };
        let long_ago = now.0 - base;
        let doing: HashMap<AgentId, Doing> = [
            (agent(1), doing(Activity::Retrying, base + 1_000)),
            (agent(2), doing(Activity::Retrying, base + 1_001)),
            (agent(3), doing(Activity::Failed, base + 900)),
            (agent(4), doing(Activity::Failed, base + 900)),
            (agent(5), doing(Activity::Failed, base + 800)),
            (agent(6), doing(Activity::Working, base + 950)),
            (agent(7), doing(Activity::Failed, base + 700)),
            (agent(8), doing(Activity::Retrying, long_ago)),
            (agent(9), doing(Activity::Failed, base + 600)),
            (agent(10), doing(Activity::Retrying, long_ago + 1)),
            (agent(17), doing(Activity::Retrying, base + 1_000)),
        ]
        .into();
        let outside: HashMap<AgentId, Outside> = [
            (agent(3), Outside::Allowance("work".to_owned())),
            (agent(5), Outside::Allowance("home".to_owned())),
            (agent(7), Outside::Allowance("home".to_owned())),
            (agent(9), Outside::Model(ModelTrouble::Key)),
        ]
        .into();
        let turn = |at, ended| LastTurn {
            at: UnixMs(at),
            ended,
        };
        let turns: BTreeMap<AgentId, LastTurn> = [
            (agent(7), turn(5, Some(TurnEnd::Stopped))),
            (agent(11), turn(5, Some(TurnEnd::Stopped))),
            (agent(12), turn(5, Some(TurnEnd::Cancelled))),
            // The user cancelled 13's request after stopping 14.
            (agent(13), turn(6, Some(TurnEnd::Cancelled))),
            (agent(14), turn(5, Some(TurnEnd::Stopped))),
            // 16 took a turn after the user stopped 15, and is done.
            (agent(15), turn(5, Some(TurnEnd::Stopped))),
            (agent(16), turn(6, None)),
            // The host went down under 18's turn and 19's; 21 took a turn
            // in 19's thread since.
            (agent(18), turn(5, Some(TurnEnd::Interrupted))),
            (agent(19), turn(5, Some(TurnEnd::Interrupted))),
            (agent(21), turn(6, None)),
        ]
        .into();
        let stuck = |provider: &str, trouble, since| ThreadWork::Stuck {
            provider: provider.into(),
            trouble,
            since: UnixMs(since),
        };
        // 3's thread and 11's start again; 20's starts.
        let starting = [thread(3), thread(11), thread(20)];
        assert_eq!(
            work_of_threads(
                now,
                &doing,
                &outside,
                &turns,
                &starting,
                thread_of,
                provider_of
            ),
            [
                (
                    thread(1),
                    stuck("gpt", ModelTrouble::Unreachable, base + 1_000)
                ),
                (
                    thread(2),
                    stuck("gpt", ModelTrouble::Unreachable, base + 1_000)
                ),
                (
                    thread(3),
                    ThreadWork::AllowanceEmpty {
                        account: "work".into(),
                        since: UnixMs(base + 900),
                    }
                ),
                (
                    thread(5),
                    ThreadWork::AllowanceEmpty {
                        account: "home".into(),
                        since: UnixMs(base + 800),
                    }
                ),
                (
                    thread(7),
                    ThreadWork::AllowanceEmpty {
                        account: "home".into(),
                        since: UnixMs(base + 700),
                    }
                ),
                (thread(8), stuck("gpt", ModelTrouble::Outage, long_ago)),
                (thread(9), stuck("gemini", ModelTrouble::Key, base + 600)),
                (
                    thread(10),
                    stuck("gpt", ModelTrouble::Unreachable, long_ago + 1)
                ),
                (thread(11), ThreadWork::Working),
                (thread(12), ThreadWork::CancelledByYou),
                (thread(13), ThreadWork::CancelledByYou),
                (thread(18), ThreadWork::Interrupted { since: UnixMs(5) }),
                (thread(20), ThreadWork::Working),
            ]
        );
    }

    /// A failure's words say what failed it from outside its work, and
    /// read back; a failure of the work's own, whatever it mentions, is
    /// none.
    #[test]
    fn a_failure_says_what_failed_it_from_outside_its_work() {
        for trouble in [ModelTrouble::Key, ModelTrouble::Model, ModelTrouble::Outage] {
            let said = crate::inference::failed_for(trouble, "401 Unauthorized");
            assert_eq!(Outside::of(&said), Some(Outside::Model(trouble)), "{said}");
        }
        assert_eq!(
            Outside::of("claude/work allowance empty"),
            Some(Outside::Allowance("work".into()))
        );
        for own in [
            "cargo exited 101",
            "key refused",
            "the test says key refused · twice",
            "unreachable · connection refused",
        ] {
            assert_eq!(Outside::of(own), None, "{own}");
        }
    }

    #[test]
    fn a_launch_failure_explains_recovery_even_without_other_transcript_lines() {
        let error =
            "capture Claude mount /tmp/fixture/claude-accounts/default: Operation not permitted";
        let mut tail = StopTail::default();
        tail.push(error);
        assert_eq!(
            tail.body(Stop::Failed, error, true),
            "failed · capture Claude mount ‹host path›: Operation not permitted\n\nThis agent cannot start. Reply to retry, change its runtime, or start another agent."
        );
    }

    #[test]
    fn a_retrying_agent_works_until_it_is_stuck() {
        let retry = Doing {
            activity: Activity::Retrying,
            since: UnixMs(10),
        };
        let deadline = retry.stuck_at().unwrap();
        assert!(is_working(retry, UnixMs(deadline.0 - 1)));
        assert!(!is_working(retry, deadline));
        assert!(!is_working(
            Doing {
                activity: Activity::Waiting,
                ..retry
            },
            UnixMs(15)
        ));
    }
}
