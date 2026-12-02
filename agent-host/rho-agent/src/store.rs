//! The agent store: workset logs, the heads projected from them, and the
//! mail ([ARCH-agent-host](../../specs/ARCH-agent-host.md)).
//!
//! Each workset has one log, keyed by `(workset, wpos)`, dense from zero and
//! never rewritten. Agent and workset heads are folded from it in the same
//! transaction as every append. Mail is one host-wide log ([`mail`]).
//! Deleting a workset removes its log and heads; mail stays.

use redb::TableDefinition;
use rho_agent_types::{
    Address, AgentId, ChatSeq, Props, Role, UnixMs, WorksetId, WorksetKind, Wpos,
};
use rho_db::{ReadTxn, Sen, SenValue, WriteTxn};
use senax_encoder::{Decode, Encode};

use crate::entry::{CompactionState, Notice, StartupFailure};
use crate::log::ClaudeRewind;
use crate::record::{AgentSpec, Event, Record};

type WorksetKey = [u8; 6];

const WORKSET_LOG: TableDefinition<(WorksetKey, u64), Sen<Record<'static>>> =
    TableDefinition::new("workset_log");
const WORKSET_HEADS: TableDefinition<WorksetKey, Sen<WorksetHead>> =
    TableDefinition::new("workset_heads");
const AGENT_HEADS: TableDefinition<AgentId, Sen<AgentHead>> =
    TableDefinition::new("workset_agent_heads");
/// The agents with a turn in hand, by when they began it: a host that
/// comes up after going down under them finds whose work it lost.
const AT_WORK: TableDefinition<AgentId, u64> = TableDefinition::new("agents_at_work");

/// What a workset is, folded from its log.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct WorksetHead {
    pub kind: WorksetKind,
    /// What Python said the workset is (`WorksetPropsSet`): replaced at
    /// will before its first agent, and set once after it if they were
    /// never set. Only Python reads them.
    pub props: Props,
    pub created_at: UnixMs,
    /// Where the next row goes.
    pub next: Wpos,
    /// Its agents, in creation order.
    pub agents: Vec<AgentId>,
}

/// What an agent is now, folded from its rows in its workset's log.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct AgentHead {
    pub workset: WorksetId,
    pub spec: AgentSpec,
    pub created_at: UnixMs,
    /// Its `AgentCreated` row.
    pub created: Wpos,
    /// Its newest row.
    pub last: Wpos,
    /// The newest message a `Request` carried to it.
    pub delivered: ChatSeq,
    /// A Claude rewind whose destination is not verified yet.
    pub claude_rewind: Option<ClaudeRewind>,
    pub native: NativeCursor,
    #[senax(default)]
    pub startup_failure: Option<StartupFailure>,
    /// Its newest turn, or the user's end of its work after it.
    #[senax(default)]
    pub last_turn: Option<LastTurn>,
}

/// When an agent last started a turn or had it ended before its time,
/// and which. Its thread says what the newest of its agents' says: an end
/// until any agent there takes a turn after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct LastTurn {
    pub at: UnixMs,
    #[senax(rename = "ended_by_user")]
    pub ended: Option<TurnEnd>,
}

/// What ended an agent's work before its time: the user, all of it (`stop
/// agent`) or the request it had in flight (`cancel agent request`), or
/// the host going down under its turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum TurnEnd {
    Stopped,
    Cancelled,
    Interrupted,
}

/// The native replay position and recovery facts, derived from the agent's
/// visible rows.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub struct NativeCursor {
    /// Where the native context starts: after the request a compaction
    /// answered, or the agent's creation.
    pub from: Wpos,
    /// The agent's newest request, which a compacting step answers.
    request: Option<Wpos>,
    pub archived: bool,
    /// A request was ever made: a restart owes a notice.
    pub woken: bool,
    pub compaction: CompactionState,
}

impl NativeCursor {
    fn observe(&mut self, pos: Wpos, event: &Event<'_>) {
        match event {
            Event::Request {
                notices, compact, ..
            } => {
                self.compaction
                    .observe_request(*compact, !notices.is_empty());
                self.request = Some(pos);
                self.woken = true;
            }
            Event::Step { carry, usage, .. } => {
                self.compaction.observe_step(carry, usage.as_ref());
                // The context starts just after the request.
                if carry.has_compaction()
                    && let Some(request) = self.request
                {
                    self.from = request.next();
                }
                self.request = None;
            }
            Event::CompactionTrigger { manual, .. } => self.compaction.observe_trigger(*manual),
            Event::Notice {
                notice: Notice::Archived | Notice::StoppedByUser,
                ..
            } => self.archived = true,
            Event::Notice {
                notice: Notice::FreshNotebook,
                ..
            } => self.archived = false,
            _ => {}
        }
    }
}

impl AgentHead {
    fn fold(&mut self, pos: Wpos, at: UnixMs, event: &Event<'_>) {
        let turn = |ended| Some(LastTurn { at, ended });
        self.last = pos;
        self.native.observe(pos, event);
        match event {
            Event::AgentChanged { spec, .. } => {
                if self.spec.runtime != spec.runtime {
                    self.startup_failure = None;
                }
                self.spec = spec.clone();
            }
            Event::Notice {
                notice: Notice::StartupFailed(failure),
                ..
            } if failure.runtime == self.spec.runtime => {
                self.startup_failure = Some(failure.clone())
            }
            Event::Notice {
                notice: Notice::StoppedByUser,
                ..
            } => self.last_turn = turn(Some(TurnEnd::Stopped)),
            Event::Notice {
                notice: Notice::Cancelled,
                ..
            } => self.last_turn = turn(Some(TurnEnd::Cancelled)),
            Event::Notice {
                notice: Notice::Interrupted,
                ..
            } => self.last_turn = turn(Some(TurnEnd::Interrupted)),
            Event::Notice {
                notice: Notice::FreshNotebook,
                ..
            } => self.last_turn = turn(None),
            Event::Request { inputs, .. } => {
                self.startup_failure = None;
                self.last_turn = turn(None);
                let newest = inputs.iter().filter_map(|input| input.message).max();
                if let Some(newest) = newest {
                    self.delivered = self.delivered.max(newest.0);
                }
            }
            Event::RewindPending { rewind, .. } => self.claude_rewind = rewind.clone(),
            _ => {}
        }
    }
}

/// One append, after it commits: what a follower needs to read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appended {
    Row {
        workset: WorksetId,
        pos: Wpos,
    },
    Mail(ChatSeq),
    /// Peer mail ([`peer`]): the chat log did not move, but an agent has a
    /// message to read.
    Peer(ChatSeq),
    WorksetDeleted(WorksetId),
}

/// The database's append observer, so a reader learns of every commit
/// without each writer carrying a channel. A lagged reader catches up from
/// the tables, which are the truth.
pub struct Feed {
    sender: tokio::sync::broadcast::Sender<Appended>,
}

pub fn feed(db: &rho_db::RhoDb) -> tokio::sync::broadcast::Receiver<Appended> {
    db.observer(|| Feed {
        sender: tokio::sync::broadcast::Sender::new(4096),
    })
    .sender
    .subscribe()
}

fn tell(write: &mut WriteTxn, appended: Appended) {
    if let Some(feed) = write.observer::<Feed>() {
        let sender = feed.sender.clone();
        write.after_commit(move || {
            let _ = sender.send(appended);
        });
    }
}

fn log_range(workset: WorksetId, from: Wpos) -> std::ops::RangeInclusive<(WorksetKey, u64)> {
    (workset.0, from.0)..=(workset.0, u64::MAX)
}

/// An agent's rows that are still its history, oldest first: a `Rewound`
/// takes back the agent's rows from `to` up to itself.
fn visible(rows: Vec<(Wpos, Record<'static>)>) -> Vec<(Wpos, Record<'static>)> {
    let mut kept: Vec<(Wpos, Record<'static>)> = Vec::with_capacity(rows.len());
    for (pos, record) in rows {
        if let Event::Rewound { to, .. } = &record.event {
            let keep = kept.partition_point(|(kept, _)| kept < to);
            kept.truncate(keep);
        }
        kept.push((pos, record));
    }
    kept
}

pub trait StoreRead {
    fn workset(&self, workset: WorksetId) -> Option<WorksetHead>;
    fn worksets(&self) -> Vec<(WorksetId, WorksetHead)>;
    fn agent(&self, agent: AgentId) -> Option<AgentHead>;
    fn agents(&self) -> Vec<(AgentId, AgentHead)>;
    /// The agents with a turn in hand as the host last heard
    /// ([`StoreWrite::set_at_work`]), and since when.
    fn at_work(&self) -> Vec<(AgentId, UnixMs)>;
    /// Up to `limit` rows of a workset from `from`.
    fn workset_rows(
        &self,
        workset: WorksetId,
        from: Wpos,
        limit: usize,
    ) -> Vec<(Wpos, Record<'static>)>;
    fn workset_row(&self, workset: WorksetId, pos: Wpos) -> Option<Record<'static>>;
    /// The agent's visible rows from `from`, rewinds applied.
    fn agent_rows(&self, agent: AgentId, from: Wpos) -> Vec<(Wpos, Record<'static>)>;
    /// Up to `limit` of the agent's rows from `from`, every one as logged,
    /// rewinds included and not applied.
    fn agent_log(&self, agent: AgentId, from: Wpos, limit: usize) -> Vec<(Wpos, Record<'static>)>;
    /// Up to `limit` of the agent's rows before `before`, newest first, as
    /// logged.
    fn agent_log_before(
        &self,
        agent: AgentId,
        before: Wpos,
        limit: usize,
    ) -> Vec<(Wpos, Record<'static>)>;
}

impl StoreRead for ReadTxn {
    fn workset(&self, workset: WorksetId) -> Option<WorksetHead> {
        self.open_table(WORKSET_HEADS)
            .get(workset.0)
            .map(|head| head.value().into_owned())
    }

    fn worksets(&self) -> Vec<(WorksetId, WorksetHead)> {
        self.open_table(WORKSET_HEADS)
            .iter()
            .map(|(key, head)| (WorksetId(key.value()), head.value().into_owned()))
            .collect()
    }

    fn agent(&self, agent: AgentId) -> Option<AgentHead> {
        self.open_table(AGENT_HEADS)
            .get(agent)
            .map(|head| head.value().into_owned())
    }

    fn agents(&self) -> Vec<(AgentId, AgentHead)> {
        self.open_table(AGENT_HEADS)
            .iter()
            .map(|(key, head)| (key.value(), head.value().into_owned()))
            .collect()
    }

    fn at_work(&self) -> Vec<(AgentId, UnixMs)> {
        self.open_table(AT_WORK)
            .iter()
            .map(|(agent, since)| (agent.value(), UnixMs(since.value())))
            .collect()
    }

    fn workset_rows(
        &self,
        workset: WorksetId,
        from: Wpos,
        limit: usize,
    ) -> Vec<(Wpos, Record<'static>)> {
        self.open_table(WORKSET_LOG)
            .range(log_range(workset, from))
            .take(limit)
            .map(|(key, record)| (Wpos(key.value().1), record.value().into_owned()))
            .collect()
    }

    fn workset_row(&self, workset: WorksetId, pos: Wpos) -> Option<Record<'static>> {
        self.open_table(WORKSET_LOG)
            .get((workset.0, pos.0))
            .map(|record| record.value().into_owned())
    }

    fn agent_rows(&self, agent: AgentId, from: Wpos) -> Vec<(Wpos, Record<'static>)> {
        let Some(head) = self.agent(agent) else {
            return Vec::new();
        };
        // Rewinds are read from the agent's start, so one that hides rows
        // after `from` is seen even when it was made from before `from`.
        let positions = agent_rows::after(self, agent, Wpos::ZERO, usize::MAX);
        let rows = positions
            .into_iter()
            .map(|pos| {
                (
                    pos,
                    self.workset_row(head.workset, pos).expect("an indexed row"),
                )
            })
            .collect();
        visible(rows)
            .into_iter()
            .filter(|(pos, _)| *pos >= from)
            .collect()
    }

    fn agent_log(&self, agent: AgentId, from: Wpos, limit: usize) -> Vec<(Wpos, Record<'static>)> {
        let Some(head) = self.agent(agent) else {
            return Vec::new();
        };
        agent_rows::after(self, agent, from, limit)
            .into_iter()
            .map(|pos| {
                (
                    pos,
                    self.workset_row(head.workset, pos).expect("an indexed row"),
                )
            })
            .collect()
    }

    fn agent_log_before(
        &self,
        agent: AgentId,
        before: Wpos,
        limit: usize,
    ) -> Vec<(Wpos, Record<'static>)> {
        let Some(head) = self.agent(agent) else {
            return Vec::new();
        };
        agent_rows::before(self, agent, before, limit)
            .into_iter()
            .map(|pos| {
                (
                    pos,
                    self.workset_row(head.workset, pos).expect("an indexed row"),
                )
            })
            .collect()
    }
}

pub trait StoreWrite {
    fn init_store_tables(&mut self);
    /// A new workset with its first row. Panics if the id is taken.
    fn create_workset(&mut self, workset: WorksetId, at: UnixMs, kind: WorksetKind, code: String);
    /// Append one row to a workset's log, folding the heads it changes.
    fn append(&mut self, workset: WorksetId, record: &Record<'_>) -> anyhow::Result<Wpos>;
    /// Remove a workset's log and heads. Chat stays.
    fn delete_workset(&mut self, workset: WorksetId) -> bool;
    /// An agent's head, read inside this transaction.
    fn agent_head(&mut self, agent: AgentId) -> Option<AgentHead>;
    /// Whether `agent` has a turn in hand, and since when.
    fn set_at_work(&mut self, agent: AgentId, since: Option<UnixMs>);
}

impl StoreWrite for WriteTxn {
    fn init_store_tables(&mut self) {
        self.open_table(WORKSET_LOG);
        self.open_table(WORKSET_HEADS);
        self.open_table(AGENT_HEADS);
        self.open_table(AT_WORK);
        self.init_mail_tables();
        self.init_label_tables();
        self.init_gccp_tables();
        peer::init_peer_tables(self);
        agent_rows::init(self);
    }

    fn create_workset(&mut self, workset: WorksetId, at: UnixMs, kind: WorksetKind, code: String) {
        assert!(
            self.open_table(WORKSET_HEADS).get(workset.0).is_none(),
            "workset {workset} exists"
        );
        let head = WorksetHead {
            kind: kind.clone(),
            props: Props::new(),
            created_at: at,
            next: Wpos::ZERO,
            agents: Vec::new(),
        };
        self.open_table(WORKSET_HEADS)
            .insert(workset.0, SenValue::borrowed(&head));
        self.append(
            workset,
            &Record {
                at,
                event: Event::WorksetCreated { kind, code },
            },
        )
        .expect("a new workset takes its first row");
    }

    fn append(&mut self, workset: WorksetId, record: &Record<'_>) -> anyhow::Result<Wpos> {
        let mut head = self
            .open_table(WORKSET_HEADS)
            .get(workset.0)
            .map(|head| head.value().into_owned())
            .ok_or_else(|| anyhow::anyhow!("no workset {workset}"))?;
        let pos = head.next;
        anyhow::ensure!(
            (pos == Wpos::ZERO) == matches!(record.event, Event::WorksetCreated { .. }),
            "a workset's creation is its first row and nothing else is"
        );
        match (&record.event, record.event.agent()) {
            (Event::AgentCreated { agent, spec }, _) => {
                anyhow::ensure!(
                    self.open_table(AGENT_HEADS).get(*agent).is_none(),
                    "agent {} exists",
                    agent.encoded()
                );
                head.agents.push(*agent);
                let agent_head = AgentHead {
                    workset,
                    spec: spec.clone(),
                    created_at: record.at,
                    created: pos,
                    last: pos,
                    delivered: ChatSeq::ZERO,
                    claude_rewind: None,
                    startup_failure: None,
                    last_turn: None,
                    native: NativeCursor {
                        from: pos,
                        ..NativeCursor::default()
                    },
                };
                self.open_table(AGENT_HEADS)
                    .insert(*agent, SenValue::borrowed(&agent_head));
            }
            (_, Some(agent)) => {
                let mut agent_head = self
                    .open_table(AGENT_HEADS)
                    .get(agent)
                    .map(|head| head.value().into_owned())
                    .filter(|head| head.workset == workset)
                    .ok_or_else(|| {
                        anyhow::anyhow!("no agent {} in workset {workset}", agent.encoded())
                    })?;
                if let Event::Rewound { to, .. } = &record.event {
                    anyhow::ensure!(
                        *to > agent_head.created && *to <= agent_head.last,
                        "a rewind stays within the agent's history"
                    );
                }

                if let Event::Rewound { to, .. } = record.event {
                    for (old, row) in visible(agent_history_in_write(self, agent, workset))
                        .into_iter()
                        .rev()
                    {
                        if old < to {
                            break;
                        }
                        if let Event::MailWritten {
                            message, version, ..
                        } = row.event
                        {
                            self.take_back_mail(record.at, agent, message, version);
                        }
                    }
                }
                agent_head.fold(pos, record.at, &record.event);
                self.open_table(AGENT_HEADS)
                    .insert(agent, SenValue::borrowed(&agent_head));
                if matches!(record.event, Event::Rewound { .. }) {
                    // The native cursor is a fold of visible rows; a rewind
                    // changes which rows those are.
                    self.open_table(WORKSET_LOG)
                        .insert((workset.0, pos.0), SenValue::borrowed(record));
                    agent_rows::index(self, pos, record);
                    head.next = pos.next();
                    self.open_table(WORKSET_HEADS)
                        .insert(workset.0, SenValue::borrowed(&head));
                    rebuild_native(self, agent);
                    tell(self, Appended::Row { workset, pos });
                    return Ok(pos);
                }
            }
            (Event::WorksetPropsSet { props }, _) => {
                anyhow::ensure!(
                    head.agents.is_empty() || head.props.is_empty(),
                    "a workset's props are set before its first agent, or once after it"
                );
                head.props = props.clone();
            }
            (_, None) => {}
        }
        self.open_table(WORKSET_LOG)
            .insert((workset.0, pos.0), SenValue::borrowed(record));
        agent_rows::index(self, pos, record);
        head.next = pos.next();
        self.open_table(WORKSET_HEADS)
            .insert(workset.0, SenValue::borrowed(&head));
        tell(self, Appended::Row { workset, pos });
        Ok(pos)
    }

    fn agent_head(&mut self, agent: AgentId) -> Option<AgentHead> {
        self.open_table(AGENT_HEADS)
            .get(agent)
            .map(|head| head.value().into_owned())
    }

    fn set_at_work(&mut self, agent: AgentId, since: Option<UnixMs>) {
        let mut at_work = self.open_table(AT_WORK);
        match since {
            Some(since) => at_work.insert(agent, since.0),
            None => at_work.remove(agent),
        };
    }

    fn delete_workset(&mut self, workset: WorksetId) -> bool {
        let Some(head) = self
            .open_table(WORKSET_HEADS)
            .get(workset.0)
            .map(|head| head.value().into_owned())
        else {
            return false;
        };
        for agent in &head.agents {
            self.open_table(AGENT_HEADS).remove(*agent);
            agent_rows::forget(self, *agent);
        }
        let positions: Vec<u64> = self
            .open_table(WORKSET_LOG)
            .range(log_range(workset, Wpos::ZERO))
            .map(|(key, _)| key.value().1)
            .collect();
        let mut log = self.open_table(WORKSET_LOG);
        for pos in positions {
            log.remove((workset.0, pos));
        }
        drop(log);
        self.open_table(WORKSET_HEADS).remove(workset.0);
        tell(self, Appended::WorksetDeleted(workset));
        true
    }
}

fn agent_history_in_write(
    write: &mut WriteTxn,
    agent: AgentId,
    workset: WorksetId,
) -> Vec<(Wpos, Record<'static>)> {
    agent_rows::positions_in_write(write, agent)
        .into_iter()
        .map(|pos| {
            let record = write
                .open_table(WORKSET_LOG)
                .get((workset.0, pos.0))
                .expect("an indexed row")
                .value()
                .into_owned();
            (pos, record)
        })
        .collect()
}

/// Fold the native cursor again from the agent's visible rows.
fn rebuild_native(write: &mut WriteTxn, agent: AgentId) {
    let mut head = write
        .open_table(AGENT_HEADS)
        .get(agent)
        .expect("agent head")
        .value()
        .into_owned();
    let rows = agent_history_in_write(write, agent, head.workset);
    let mut cursor = NativeCursor {
        from: head.created,
        ..NativeCursor::default()
    };
    for (pos, record) in visible(rows) {
        cursor.observe(pos, &record.event);
    }
    head.native = cursor;
    write
        .open_table(AGENT_HEADS)
        .insert(agent, SenValue::borrowed(&head));
}

/// Every agent's head, read inside a write: what a migration reads.
pub(crate) fn agent_heads_in(write: &mut WriteTxn) -> Vec<(AgentId, AgentHead)> {
    write
        .open_table(AGENT_HEADS)
        .iter()
        .map(|(agent, head)| (agent.value(), head.value().into_owned()))
        .collect()
}

/// The role of an input from `from`.
pub fn role_of(from: Address) -> Role {
    match from {
        Address::User => Role::User,
        Address::Agent(_) | Address::System { .. } | Address::StartFailed => Role::Tool,
    }
}

pub(crate) mod agent_rows;
pub mod gccp;
pub mod labels;
pub mod mail;
mod migration;
pub mod peer;
pub use gccp::{GccpContact, GccpRead, GccpWrite};
pub use labels::{LabelRead, LabelWrite, RunningStart};
pub(crate) use mail::index_stops;
pub use mail::{MailHit, MailRead, MailWrite, NewMessage, ThreadHead};
pub(crate) use migration::labels_from_projects;
pub use peer::{PeerRead, PeerWrite};

/// Appends `event` as a host would have, for a test to write a log older
/// builds wrote.
#[cfg(test)]
pub(crate) fn log_event(write: &mut WriteTxn, event: rho_agent_types::ChatEvent) {
    let seq = mail::append(write, UnixMs(1), event.clone());
    write.index_mail_event(seq, &event);
}
#[cfg(test)]
mod tests;
