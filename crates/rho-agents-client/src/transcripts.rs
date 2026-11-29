//! The transcripts this client holds open.
//!
//! An agent's transcript is two things joined: the fold of its workset rows
//! and the runtime's live tail. Both land in one rendered state per agent.
//! A screen draws a [`Scope`]: a workset's agents, or one of them. Its
//! blocks are its agents' merged in the order of the workset rows that
//! told them, with a heading wherever the work turns from one agent to
//! another. Which agents are held open is the same question as which
//! agents this client asks the model thread for rows about, so it is
//! answered here.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap};
use std::hash::Hash;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use rho_agent_types::{AgentId, ChatSeq, MessageId, WorksetId, Wpos};

use crate::TranscriptFold;
use crate::protocol::transcript::Draft;
use crate::protocol::worksets::LogEvent;
use crate::state::{UiAgentState, UiAgentStatus, UiBlock, block_visible};
use crate::store::{AgentStore, FrameSummary, IncrementalUpdate, summarize, turn_open};

/// What a transcript screen shows: a workset's work, every agent of it
/// merged, or the same work narrowed to one agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    Workset(WorksetId),
    /// The agent's workset, narrowed to it.
    Agent(AgentId),
}

/// One change to an agent's transcript: a delta to the runtime's live
/// tail, or the fold of its mirror made again.
pub enum TranscriptFrame {
    Live(crate::protocol::transcript::Live),
    /// The mirror's fold, whole. What an agent's first read hands, and
    /// nothing else: a transcript is handed once and appended to after.
    Fold(UiAgentState),
    /// The rows one telling of the mirror moved.
    Folded(crate::fold::FoldDelta),
    /// What the agent's runtime is doing, as its host tells every agent's.
    Runtime(crate::protocol::transcript::RuntimeState),
}

/// What a frame did, for a caller deciding what to redraw.
pub struct FrameChange {
    /// What moved in each view that shows the agent.
    pub views: Vec<(Scope, FrameSummary)>,
    /// The frame came from the runtime, so the agent is live.
    pub was_live: bool,
}

#[derive(Default)]
pub struct Transcripts {
    /// The rendered state per agent.
    store: AgentStore,
    /// The transcript fold of every agent held open, in memory, so a row
    /// folds into it without waiting on the disk copy.
    open: HashMap<AgentId, TranscriptFold>,
    /// What each open screen draws.
    views: HashMap<Scope, View>,
    /// The open agents whose log is being read: a reread comes for each.
    reading: BTreeSet<AgentId>,
}

/// Where a block stands among the workset's rows. What the runtime is
/// still saying comes after everything told.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Order {
    Told(Wpos),
    Live,
}

/// Where `agent`'s block `index` stands among the workset's rows.
fn order(folds: &HashMap<AgentId, TranscriptFold>, agent: AgentId, index: usize) -> Order {
    folds
        .get(&agent)
        .and_then(|fold| fold.position(index))
        .map_or(Order::Live, Order::Told)
}

/// Which block of a screen's merged blocks one is, however the blocks
/// merged before it move: an agent's block by its place in the agent's
/// transcript, or the heading over that block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockId {
    Said { agent: AgentId, at: usize },
    Heading { agent: AgentId, at: usize },
}

/// What a screen draws: its blocks merged, and which each is.
pub struct Merged<'a> {
    pub state: &'a UiAgentState,
    /// Each of `state.blocks`'s.
    pub ids: &'a [BlockId],
    pub mentions: &'a Mentions,
}

/// What a screen's blocks mention from the directory and the mail: the
/// agents they head or draft for, the messages handed over, and the mail
/// written. Each is counted by the blocks that mention it, so a merge
/// counts only the blocks it moved.
#[derive(Debug, Default)]
pub struct Mentions {
    agents: HashMap<AgentId, usize>,
    delivered: HashMap<MessageId, usize>,
    writes: HashMap<(MessageId, Option<ChatSeq>), usize>,
    /// Which change this is: it moves, to a number no other has, each
    /// time something is mentioned first or no longer.
    changed: u64,
}

/// The changes of every screen's mentions, numbered apart.
static MENTIONS_CHANGED: AtomicU64 = AtomicU64::new(1);

impl Mentions {
    /// What `blocks` mention.
    pub fn of(blocks: &[Arc<UiBlock>]) -> Self {
        let mut mentions = Self::default();
        for block in blocks {
            mentions.count(block, true);
        }
        mentions
    }

    pub fn agents(&self) -> impl Iterator<Item = AgentId> + '_ {
        self.agents.keys().copied()
    }

    pub fn delivered(&self) -> impl Iterator<Item = MessageId> + '_ {
        self.delivered.keys().copied()
    }

    pub fn writes(&self) -> impl Iterator<Item = (MessageId, Option<ChatSeq>)> + '_ {
        self.writes.keys().copied()
    }

    /// Which change this is: the same number, the same mentions.
    pub fn changed(&self) -> u64 {
        self.changed
    }

    /// Counts what `block` mentions in, or out.
    fn count(&mut self, block: &UiBlock, mentioned: bool) {
        let moved = match block {
            UiBlock::AgentHeading { agent } | UiBlock::MessageDraft { from: agent, .. } => {
                tally(&mut self.agents, *agent, mentioned)
            }
            UiBlock::Delivered { message, .. } => tally(&mut self.delivered, *message, mentioned),
            UiBlock::MailWritten { message, version } => {
                tally(&mut self.writes, (*message, *version), mentioned)
            }
            _ => false,
        };
        if moved {
            self.changed = MENTIONS_CHANGED.fetch_add(1, AtomicOrdering::Relaxed);
        }
    }
}

/// Counts `key` in or out of `counts`; answers whether it was mentioned
/// first or no longer.
fn tally<K: Hash + Eq>(counts: &mut HashMap<K, usize>, key: K, mentioned: bool) -> bool {
    if mentioned {
        let count = counts.entry(key).or_default();
        *count += 1;
        *count == 1
    } else {
        match counts.get_mut(&key) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => {
                counts.remove(&key);
                true
            }
            None => unreachable!("a block counted out was counted in"),
        }
    }
}

/// A screen's blocks: its agents' transcripts, merged.
struct View {
    /// The agent whose work needs no heading: the one the screen is
    /// named after and whose brief it shows.
    lead: AgentId,
    /// The agents merged; equal places go to the one listed first.
    agents: Vec<AgentId>,
    state: UiAgentState,
    /// Which block each of `state.blocks` is.
    ids: Vec<BlockId>,
    /// Where each block of each agent stands in `state.blocks`.
    placed: HashMap<AgentId, Vec<usize>>,
    /// Where each heading stands in `state.blocks`, and whose it is.
    headings: Vec<(usize, AgentId)>,
    /// What `state.blocks` mention.
    mentions: Mentions,
    /// It was drawn whole before an agent joined it: it stays drawn while
    /// the one joining opens, rather than blanking the screen.
    drawn: bool,
}

impl View {
    fn new(lead: AgentId, agents: Vec<AgentId>) -> Self {
        Self {
            lead,
            placed: agents.iter().map(|agent| (*agent, Vec::new())).collect(),
            agents,
            state: UiAgentState {
                blocks: Vec::new(),
                status: UiAgentStatus::Idle,
                runtime: None,
                context_used: None,
                usage: Default::default(),
            },
            ids: Vec::new(),
            headings: Vec::new(),
            mentions: Mentions::default(),
            drawn: false,
        }
    }

    /// The first block that can move when `agent`'s blocks move from
    /// `from` on. Every block before it was placed without looking at the
    /// blocks that moved: those before the agent's first block that
    /// moved, and after them the others' blocks that stand before where
    /// that block now stands, with whatever heading is over them.
    fn start_of(
        &self,
        agent: AgentId,
        from: usize,
        store: &AgentStore,
        folds: &HashMap<AgentId, TranscriptFold>,
    ) -> Option<usize> {
        let placed = self.placed.get(&agent)?;
        let kept = match from.checked_sub(1) {
            None => 0,
            Some(kept) => placed
                .get(kept)
                .map_or(self.state.blocks.len(), |at| at + 1),
        };
        let rank = |agent: AgentId| self.agents.iter().position(|merged| *merged == agent);
        // Where the agent's first block that moved now stands; with none,
        // after everything.
        let moved = store
            .get(&agent)
            .filter(|state| from < state.blocks.len())
            .map(|_| (order(folds, agent, from), rank(agent)));
        let mut start = kept;
        while let Some(id) = self.ids.get(start) {
            if let BlockId::Said { agent: other, at } = *id
                && (other == agent
                    || moved.is_some_and(|moved| (order(folds, other, at), rank(other)) >= moved))
            {
                break;
            }
            start += 1;
        }
        // The heading over the first block merged again goes with it.
        while start > kept && matches!(self.ids[start - 1], BlockId::Heading { .. }) {
            start -= 1;
        }
        Some(start)
    }

    /// Merges again from block `from` on, keeping the blocks before it as
    /// the pointers they are. Answers what moved.
    fn merge_from(
        &mut self,
        from: usize,
        store: &AgentStore,
        folds: &HashMap<AgentId, TranscriptFold>,
    ) -> FrameSummary {
        let from = from.min(self.state.blocks.len());
        let old_status = self.state.status;
        let old_tail = self.state.blocks.split_off(from);
        for block in &old_tail {
            self.mentions.count(block, false);
        }
        self.ids.truncate(from);
        let kept = self.headings.partition_point(|(at, _)| *at < from);
        self.headings.truncate(kept);
        let mut speaker = self.headings.last().map_or(self.lead, |(_, agent)| *agent);
        let sources: Vec<(AgentId, &[Arc<UiBlock>])> = self
            .agents
            .iter()
            .map(|agent| {
                let blocks = store.get(agent).map_or(&[][..], |state| &state.blocks[..]);
                (*agent, blocks)
            })
            .collect();
        let mut heads: Vec<usize> = sources
            .iter()
            .map(|(agent, _)| {
                let placed = self.placed.entry(*agent).or_default();
                let held = placed.partition_point(|at| *at < from);
                placed.truncate(held);
                held
            })
            .collect();
        // Each agent with blocks left, by where its next block stands;
        // equal places go to the one listed first.
        let mut next: BinaryHeap<Reverse<(Order, usize)>> = sources
            .iter()
            .enumerate()
            .filter(|(rank, (_, blocks))| heads[*rank] < blocks.len())
            .map(|(rank, (agent, _))| Reverse((order(folds, *agent, heads[rank]), rank)))
            .collect();
        let mut last = None;
        while let Some(Reverse((_, rank))) = next.pop() {
            let (agent, blocks) = sources[rank];
            let block = &blocks[heads[rank]];
            if agent != speaker && block_visible(block) {
                self.headings.push((self.state.blocks.len(), agent));
                self.state
                    .blocks
                    .push(Arc::new(UiBlock::AgentHeading { agent }));
                self.ids.push(BlockId::Heading {
                    agent,
                    at: heads[rank],
                });
                speaker = agent;
            }
            if let Some(placed) = self.placed.get_mut(&agent) {
                placed.push(self.state.blocks.len());
            }
            self.state.blocks.push(block.clone());
            self.ids.push(BlockId::Said {
                agent,
                at: heads[rank],
            });
            heads[rank] += 1;
            if heads[rank] < blocks.len() {
                next.push(Reverse((order(folds, agent, heads[rank]), rank)));
            }
            last = Some(agent);
        }
        // The screen is as busy as whoever spoke last; with nothing said
        // yet, as its lead.
        let last = self
            .agents
            .iter()
            .filter_map(|agent| Some((*self.placed.get(agent)?.last()?, *agent)))
            .max()
            .map(|(_, agent)| agent)
            .or(last)
            .unwrap_or(self.lead);
        if let Some(state) = store.get(&last) {
            self.state.status = state.status;
            self.state.runtime = state.runtime.clone();
            self.state.context_used = state.context_used;
            self.state.usage = state.usage.clone();
        } else {
            self.state.status = UiAgentStatus::Idle;
            self.state.runtime = None;
        }
        for block in &self.state.blocks[from..] {
            self.mentions.count(block, true);
        }
        let mut summary = summarize(&old_tail, &self.state.blocks[from..]);
        if let Some(index) = &mut summary.first_changed_block {
            *index += from;
        }
        if let Some(
            IncrementalUpdate::AssistantText { index }
            | IncrementalUpdate::MessageDraft { index }
            | IncrementalUpdate::ReasoningText { index }
            | IncrementalUpdate::Tool { index },
        ) = &mut summary.incremental
        {
            *index += from;
        }
        // Ending or opening a turn changes how its last block is drawn.
        if turn_open(old_status) != turn_open(self.state.status) && !self.state.blocks.is_empty() {
            summary = summary.merge(FrameSummary {
                first_changed_block: Some(self.state.blocks.len() - 1),
                incremental: None,
            });
        }
        summary
    }
}

impl Transcripts {
    pub fn state(&self, agent_id: &AgentId) -> Option<&UiAgentState> {
        self.store.get(agent_id)
    }

    pub fn is_open(&self, agent_id: &AgentId) -> bool {
        self.open.contains_key(agent_id)
    }

    /// The agents whose rows this client wants: the transcripts it has
    /// open. Everything else it hears as a digest.
    pub fn open_agents(&self) -> BTreeSet<AgentId> {
        self.open.keys().copied().collect()
    }

    /// Every agent whose live tail has a draft, and the draft.
    pub fn drafts(&self) -> impl Iterator<Item = (AgentId, &Draft)> + '_ {
        self.store.drafts()
    }

    pub fn draft(&self, agent_id: &AgentId) -> Option<&Draft> {
        self.store.draft(agent_id)
    }

    /// Drops the live tails of agents that have no transcript open and
    /// that `keep` does not name: no live frame comes for them any more,
    /// so what their tail says has gone stale.
    pub fn forget_live_except(&mut self, keep: impl Fn(AgentId) -> bool) {
        let open = &self.open;
        self.store
            .retain(|agent_id| open.contains_key(&agent_id) || keep(agent_id));
    }

    /// The workset row that told the block `id`, and whose block it is;
    /// `None` for a heading, or what the runtime is still saying.
    pub fn told(&self, id: BlockId) -> Option<(AgentId, Wpos)> {
        match id {
            BlockId::Said { agent, at } => Some((agent, self.open.get(&agent)?.position(at)?)),
            BlockId::Heading { .. } => None,
        }
    }

    /// Whether every agent of `scope` is read to its log's end, as far as
    /// its host could be read.
    pub fn read_through(&self, scope: &Scope) -> bool {
        self.views.get(scope).is_some_and(|view| {
            view.agents
                .iter()
                .all(|agent| self.open.contains_key(agent) && !self.reading.contains(agent))
        })
    }

    /// What the screen of `scope` draws, once [`Self::show`] made it.
    /// Nothing until each of its agents is open: it would show part of
    /// the work as all of it. An agent joining a view drawn whole leaves
    /// it drawn as it opens: the joiner has next to nothing yet, and
    /// blanking would draw the whole transcript again.
    pub fn view(&self, scope: &Scope) -> Option<Merged<'_>> {
        let view = self.views.get(scope)?;
        (view.drawn || self.whole(view)).then_some(Merged {
            state: &view.state,
            ids: &view.ids,
            mentions: &view.mentions,
        })
    }

    fn whole(&self, view: &View) -> bool {
        view.agents
            .iter()
            .all(|agent| self.open.contains_key(agent))
    }

    /// Shows `scope` as the merge of `agents`, headed by `lead`, each
    /// opened with [`Self::seed`] before or after. A view already showing them
    /// is left as it is; one whose agents changed is merged again. Answers
    /// what moved.
    pub fn show(&mut self, scope: Scope, lead: AgentId, agents: Vec<AgentId>) -> FrameSummary {
        if let Some(view) = self.views.get(&scope)
            && view.lead == lead
            && view.agents == agents
        {
            return FrameSummary::nothing();
        }
        let old = self.views.remove(&scope);
        let drawn = old.as_ref().is_some_and(|old| old.drawn || self.whole(old));
        let old = old.map(|view| view.state.blocks).unwrap_or_default();
        let mut view = View::new(lead, agents);
        view.drawn = drawn;
        view.merge_from(0, &self.store, &self.open);
        let summary = summarize(&old, &view.state.blocks);
        self.views.insert(scope, view);
        summary
    }

    /// Lets go of a screen's view; the agents it showed stay open until
    /// [`Self::forget`].
    pub fn hide(&mut self, scope: &Scope) {
        self.views.remove(scope);
    }

    /// Lets go of one agent's transcript, held state and all.
    pub fn forget(&mut self, agent_id: AgentId) {
        self.open.remove(&agent_id);
        self.reading.remove(&agent_id);
        self.store.forget(agent_id);
    }

    /// Opens an agent's transcript from the fold of what the client has
    /// read of it. An agent with nothing read yet opens empty, so the rows
    /// that follow land in it. The live frame rides on its tail.
    ///
    /// Answers what moved on each view that shows the agent when it
    /// opened one, and `None` for an agent already open, which is left as
    /// it was.
    pub fn seed(
        &mut self,
        agent_id: AgentId,
        fold: TranscriptFold,
        reading: bool,
    ) -> Option<Vec<(Scope, FrameSummary)>> {
        if reading {
            self.reading.insert(agent_id);
        }
        if self.open.contains_key(&agent_id) {
            return None;
        }
        let state = fold.state();
        // In before the views merge it: they order its blocks by the fold.
        self.open.insert(agent_id, fold);
        // The one time a transcript is handed whole: nothing was here to
        // append to. Every telling after this hands the rows it moved.
        Some(self.apply(agent_id, TranscriptFrame::Fold(state)).views)
    }

    /// An open transcript folded again from everything read of it, when
    /// its log's past has been read: the past came after rows newer than
    /// it, so it is put in order with them rather than appended.
    /// Answers the state to land as a [`TranscriptFrame::Fold`]; nothing
    /// for an agent not open.
    pub fn reread(&mut self, agent_id: AgentId, fold: TranscriptFold) -> Option<UiAgentState> {
        self.reading.remove(&agent_id);
        let open = self.open.get_mut(&agent_id)?;
        *open = fold;
        Some(open.state())
    }

    /// Rows of an agent whose transcript is open, folded into the copy
    /// behind it. Positions already held are skipped, so what the reader's
    /// own open read already picked up costs nothing.
    /// Answers with the rows the telling moved, and nothing when it moved
    /// none.
    pub fn refold(
        &mut self,
        agent_id: AgentId,
        rows: &[(Wpos, LogEvent)],
    ) -> Option<crate::fold::FoldDelta> {
        let fold = self.open.get_mut(&agent_id)?;
        let mut refolded = false;
        for (pos, event) in rows {
            refolded |= fold.tell(*pos, event);
        }
        if !refolded {
            return None;
        }
        fold.delta()
    }

    /// Remove ephemeral live state while retaining mirrored history.
    pub fn disconnect(&mut self, agent_id: AgentId) -> FrameSummary {
        self.store.disconnect(agent_id)
    }

    /// Lands one frame on an agent's rendered state, and on every view
    /// that shows the agent.
    pub fn apply(&mut self, agent_id: AgentId, frame: TranscriptFrame) -> FrameChange {
        let (summary, was_live) = match frame {
            TranscriptFrame::Live(live) => (self.store.apply_live(agent_id, live), true),
            TranscriptFrame::Fold(state) => (self.store.set_fold(agent_id, state), false),
            TranscriptFrame::Folded(delta) => (self.store.apply_fold_delta(agent_id, delta), false),
            TranscriptFrame::Runtime(state) => (self.store.set_runtime(agent_id, state), false),
        };
        let views = match summary.first_changed_block {
            None => Vec::new(),
            Some(from) => self
                .views
                .iter_mut()
                .filter_map(|(scope, view)| {
                    let start = view.start_of(agent_id, from, &self.store, &self.open)?;
                    Some((*scope, view.merge_from(start, &self.store, &self.open)))
                })
                .collect(),
        };
        FrameChange { views, was_live }
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{ChatSeq, MessageId, Role, UnixMs};

    use super::*;

    impl Transcripts {
        fn seed_rows(
            &mut self,
            agent_id: AgentId,
            rows: &[(Wpos, LogEvent)],
        ) -> Option<Vec<(Scope, FrameSummary)>> {
            self.seed(agent_id, folded(agent_id, rows), false)
        }

        fn reread_rows(
            &mut self,
            agent_id: AgentId,
            rows: &[(Wpos, LogEvent)],
        ) -> Option<UiAgentState> {
            self.reread(agent_id, folded(agent_id, rows))
        }
    }

    /// The fold the model thread hands up.
    fn folded(agent_id: AgentId, rows: &[(Wpos, LogEvent)]) -> TranscriptFold {
        let mut fold = TranscriptFold::new(agent_id, rows);
        fold.delta();
        fold
    }
    use crate::protocol::worksets::{InputView, LogEvent};
    use crate::store::FrameSummary;

    fn agent() -> AgentId {
        AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(0)).expect("an agent id")
    }

    fn other() -> AgentId {
        AgentId::from_counter(2, &rho_agent_types::AgentIdDomain(0)).expect("an agent id")
    }

    /// The user's message to the agent, then the input that hands it over
    /// and the request that carries it: one told turn.
    /// The input that hands the agent the user's message and the request
    /// that carries it: one told turn.
    fn turn(message: u64, pos: u64, text: &str, at: u64) -> Vec<(Wpos, LogEvent)> {
        vec![(
            Wpos(pos),
            LogEvent::Request {
                agent: agent(),
                inputs: vec![InputView {
                    message: Some(MessageId(ChatSeq(message))),
                    text: text.to_owned(),
                    role: Role::User,
                }],
                answers: true,
                compaction: false,
                timing: None,
                output: String::new(),
                at: UnixMs(at),
            },
        )]
    }

    fn texts(transcripts: &Transcripts) -> Vec<String> {
        transcripts
            .state(&agent())
            .expect("the open state")
            .blocks
            .iter()
            .filter_map(|block| match &**block {
                crate::state::UiBlock::UserMessage { text }
                | crate::state::UiBlock::Delivered { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Opening an agent reads what was read of it once; the rows that
    /// follow cost the rows they are, not the transcript they land in.
    #[test]
    fn an_open_transcript_grows_by_what_it_is_told() {
        let mut transcripts = Transcripts::default();
        let agent_id = agent();
        assert!(!transcripts.is_open(&agent_id));

        let opened = transcripts.seed_rows(agent_id, &turn(0, 0, "first", 1));
        assert!(opened.is_some());
        assert!(transcripts.is_open(&agent_id));
        assert_eq!(
            transcripts.open_agents(),
            BTreeSet::from([agent_id]),
            "an open transcript is what this client asks for rows about"
        );
        assert_eq!(texts(&transcripts), ["first"]);
        let held = transcripts.state(&agent_id).unwrap().blocks.len();

        let delta = transcripts
            .refold(agent_id, &turn(1, 2, "second", 2))
            .expect("the telling moved rows");
        assert_eq!(
            delta.from, held,
            "the transcript is appended to, not remade"
        );

        transcripts.apply(agent_id, TranscriptFrame::Folded(delta));
        assert_eq!(texts(&transcripts), ["first", "second"]);

        assert!(
            transcripts
                .refold(agent_id, &turn(1, 2, "second", 2))
                .is_none(),
            "a page read twice moves nothing"
        );
        let elsewhere = (
            Wpos(9),
            LogEvent::Request {
                agent: other(),
                inputs: Vec::new(),
                answers: true,
                compaction: false,
                timing: None,
                output: String::new(),
                at: UnixMs(3),
            },
        );
        assert!(
            transcripts.refold(agent_id, &[elsewhere]).is_none(),
            "a row about another agent in the workset is not this transcript"
        );
    }

    /// A transcript is opened once, even one with nothing read yet; a
    /// second open leaves what is held alone rather than handing it whole
    /// again.
    #[test]
    fn a_transcript_is_handed_whole_once() {
        let mut transcripts = Transcripts::default();
        let agent_id = agent();
        assert!(
            transcripts.seed_rows(agent_id, &[]).is_some(),
            "a fresh agent opens empty"
        );
        assert!(
            transcripts
                .seed_rows(agent_id, &turn(0, 0, "again", 1))
                .is_none(),
            "already open"
        );
        let delta = transcripts
            .refold(agent_id, &turn(0, 0, "first", 1))
            .expect("rows land in the empty transcript");
        transcripts.apply(agent_id, TranscriptFrame::Folded(delta));
        assert_eq!(texts(&transcripts), ["first"]);

        transcripts.forget(agent_id);
        assert!(!transcripts.is_open(&agent_id));
        assert!(transcripts.state(&agent_id).is_none());
        assert!(transcripts.open_agents().is_empty());
    }

    /// The log's past, read after newer rows, is folded in order when the
    /// transcript is read again whole, and is not told again after.
    #[test]
    fn a_reread_puts_the_past_in_order() {
        let mut transcripts = Transcripts::default();
        let agent_id = agent();
        let first = turn(0, 0, "first", 1);
        let second = turn(1, 2, "second", 5);
        assert!(transcripts.seed_rows(agent_id, &[]).is_some());
        let delta = transcripts.refold(agent_id, &second).expect("rows land");
        transcripts.apply(agent_id, TranscriptFrame::Folded(delta));
        assert_eq!(texts(&transcripts), ["second"]);
        let all = [first, second.clone()].concat();
        let state = transcripts.reread_rows(agent_id, &all).expect("open");
        transcripts.apply(agent_id, TranscriptFrame::Fold(state));
        assert_eq!(texts(&transcripts), ["first", "second"]);
        assert!(
            transcripts.refold(agent_id, &second).is_none(),
            "what the reread held is not told again"
        );
        assert!(transcripts.reread_rows(other(), &all).is_none(), "not open");
    }

    /// Rows for an agent nobody has open are dropped: the client folds
    /// only what a reader is looking at.
    #[test]
    fn rows_for_a_closed_transcript_cost_nothing() {
        let mut transcripts = Transcripts::default();
        assert!(
            transcripts
                .refold(agent(), &turn(0, 0, "first", 1))
                .is_none()
        );
        assert!(transcripts.state(&agent()).is_none());
    }
    fn workset() -> Scope {
        Scope::Workset("0123456789ab".parse().unwrap())
    }

    /// What `agent` said at `pos`: one reply of one text.
    fn said(agent: AgentId, pos: u64, text: &str) -> (Wpos, LogEvent) {
        (
            Wpos(pos),
            LogEvent::Replied {
                agent,
                items: vec![crate::protocol::transcript::Item::Text {
                    text: text.to_owned(),
                    phase: None,
                }],
                compacted: false,
                usage: None,
                context_used: None,
                at: UnixMs(pos),
            },
        )
    }

    /// A view as lines: whose heading, or what was said.
    fn lines(transcripts: &Transcripts, scope: &Scope) -> Vec<String> {
        transcripts
            .view(scope)
            .expect("a shown view")
            .state
            .blocks
            .iter()
            .filter_map(|block| match &**block {
                UiBlock::AgentHeading { agent } if *agent == self::agent() => {
                    Some("# lead".to_owned())
                }
                UiBlock::AgentHeading { .. } => Some("# helper".to_owned()),
                UiBlock::AssistantMessage { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Lands what a telling moved, as the system does, and answers what
    /// moved on `scope`.
    fn tell(
        transcripts: &mut Transcripts,
        scope: &Scope,
        agent: AgentId,
        rows: &[(Wpos, LogEvent)],
    ) -> FrameSummary {
        let delta = transcripts.refold(agent, rows).expect("the rows are new");
        transcripts
            .apply(agent, TranscriptFrame::Folded(delta))
            .views
            .into_iter()
            .find(|(moved, _)| moved == scope)
            .map_or(FrameSummary::nothing(), |(_, summary)| summary)
    }

    /// A workset's transcript is one chronological log: the agents' work
    /// interleaves by the row that told it, and a heading names whoever
    /// takes over. Narrowed to one agent, it is that agent's alone.
    #[test]
    fn a_workset_merges_its_agents_in_the_order_they_worked() {
        let (lead, helper) = (agent(), other());
        let mut transcripts = Transcripts::default();
        transcripts.seed_rows(lead, &[said(lead, 0, "plan"), said(lead, 4, "review")]);
        transcripts.seed_rows(helper, &[said(helper, 2, "patch")]);
        transcripts.show(workset(), lead, vec![lead, helper]);
        transcripts.show(Scope::Agent(helper), helper, vec![helper]);
        assert_eq!(
            lines(&transcripts, &workset()),
            ["plan", "# helper", "patch", "# lead", "review"]
        );
        assert_eq!(lines(&transcripts, &Scope::Agent(helper)), ["patch"]);

        // The helper works on after the lead: appended, under its heading.
        let moved = tell(
            &mut transcripts,
            &workset(),
            helper,
            &[said(helper, 6, "tested")],
        );
        assert_eq!(
            lines(&transcripts, &workset()),
            [
                "plan", "# helper", "patch", "# lead", "review", "# helper", "tested"
            ]
        );
        assert_eq!(
            moved.first_changed_block,
            Some(5),
            "what stood before the helper's new work is not drawn again"
        );
        assert_eq!(
            lines(&transcripts, &Scope::Agent(helper)),
            ["patch", "tested"]
        );
    }

    /// A workset shown before each of its agents is opened shows nothing
    /// rather than part of the work, then all of it, merged in order.
    #[test]
    fn a_view_waits_for_each_of_its_agents() {
        let (lead, helper) = (agent(), other());
        let mut transcripts = Transcripts::default();
        transcripts.show(workset(), lead, vec![lead, helper]);
        transcripts.seed_rows(lead, &[said(lead, 0, "plan"), said(lead, 4, "review")]);
        assert!(
            transcripts.view(&workset()).is_none(),
            "the helper is not open"
        );
        transcripts.seed_rows(helper, &[said(helper, 2, "patch")]);
        assert_eq!(
            lines(&transcripts, &workset()),
            ["plan", "# helper", "patch", "# lead", "review"]
        );
    }

    /// An agent joining a view drawn whole leaves it drawn as it opens,
    /// and the joiner's steps land in it once it is open.
    #[test]
    fn a_view_drawn_whole_stays_drawn_while_an_agent_joins() {
        let (lead, helper) = (agent(), other());
        let mut transcripts = Transcripts::default();
        transcripts.show(workset(), lead, vec![lead]);
        transcripts.seed_rows(lead, &[said(lead, 0, "plan"), said(lead, 4, "review")]);
        transcripts.show(workset(), lead, vec![lead, helper]);
        assert_eq!(lines(&transcripts, &workset()), ["plan", "review"]);
        assert!(
            !transcripts.read_through(&workset()),
            "the helper is not open"
        );
        transcripts.seed_rows(helper, &[said(helper, 2, "patch")]);
        assert_eq!(
            lines(&transcripts, &workset()),
            ["plan", "# helper", "patch", "# lead", "review"]
        );
    }

    /// A scope is read through once the read of each of its agents that
    /// was reading has ended, and not before.
    #[test]
    fn a_scope_is_read_through_when_each_read_ends() {
        let (lead, helper) = (agent(), other());
        let mut transcripts = Transcripts::default();
        transcripts.show(workset(), lead, vec![lead, helper]);
        transcripts.seed(lead, folded(lead, &[]), true);
        transcripts.seed(helper, folded(helper, &[]), false);
        assert!(
            !transcripts.read_through(&workset()),
            "the lead's read goes on"
        );
        transcripts.reread(helper, folded(helper, &[]));
        assert!(
            !transcripts.read_through(&workset()),
            "another agent's read ended"
        );
        transcripts.reread(lead, folded(lead, &[said(lead, 0, "plan")]));
        assert!(transcripts.read_through(&workset()));
    }

    /// An agent's own transcript costs what its rows change, as before
    /// worksets: appending a step re-merges nothing before it, and a
    /// growing reply keeps its in-place update.
    #[test]
    fn one_agent_view_moves_only_what_its_agent_moved() {
        let lead = agent();
        let mut transcripts = Transcripts::default();
        transcripts.seed_rows(lead, &[said(lead, 0, "one"), said(lead, 1, "two")]);
        let scope = Scope::Agent(lead);
        let shown = transcripts.show(scope, lead, vec![lead]);
        assert_eq!(
            shown.first_changed_block,
            Some(0),
            "a new view is drawn whole"
        );
        let held = transcripts.view(&scope).unwrap().state.blocks.len();
        assert_eq!(
            transcripts.show(scope, lead, vec![lead]),
            FrameSummary::nothing(),
            "showing it again moves nothing"
        );
        let moved = tell(&mut transcripts, &scope, lead, &[said(lead, 2, "three")]);
        assert_eq!(moved.first_changed_block, Some(held));
        assert_eq!(lines(&transcripts, &scope), ["one", "two", "three"]);
    }

    /// A rewind takes back the helper's step from the merge and the
    /// heading that only stood for it.
    #[test]
    fn a_rewind_takes_back_its_steps_and_their_heading() {
        let (lead, helper) = (agent(), other());
        let mut transcripts = Transcripts::default();
        transcripts.seed_rows(lead, &[said(lead, 0, "plan")]);
        transcripts.seed_rows(helper, &[said(helper, 2, "wrong turn")]);
        transcripts.show(workset(), lead, vec![lead, helper]);
        assert_eq!(
            lines(&transcripts, &workset()),
            ["plan", "# helper", "wrong turn"]
        );
        let rewound = (
            Wpos(3),
            LogEvent::Rewound {
                agent: helper,
                to: Wpos(2),
                at: UnixMs(3),
            },
        );
        let moved = tell(&mut transcripts, &workset(), helper, &[rewound]);
        assert_eq!(lines(&transcripts, &workset()), ["plan"]);
        assert!(moved.first_changed_block.is_some());
    }

    /// An agent that joins the workset is merged in where its work
    /// stands, not appended after everything shown.
    #[test]
    fn an_agent_joining_is_merged_in_place() {
        let (lead, helper) = (agent(), other());
        let mut transcripts = Transcripts::default();
        transcripts.seed_rows(lead, &[said(lead, 0, "plan"), said(lead, 9, "merged")]);
        transcripts.show(workset(), lead, vec![lead]);
        transcripts.seed_rows(helper, &[said(helper, 5, "patch")]);
        let moved = transcripts.show(workset(), lead, vec![lead, helper]);
        assert_eq!(
            lines(&transcripts, &workset()),
            ["plan", "# helper", "patch", "# lead", "merged"]
        );
        assert_eq!(moved.first_changed_block, Some(1));
    }

    /// A block merged in before others leaves them known as they were:
    /// each is its agent's block, not a place among the merged.
    #[test]
    fn a_block_merged_in_before_others_leaves_their_ids() {
        let (lead, helper) = (agent(), other());
        let mut transcripts = Transcripts::default();
        transcripts.seed_rows(lead, &[said(lead, 0, "plan"), said(lead, 9, "merged")]);
        transcripts.show(workset(), lead, vec![lead]);
        // Where the block saying `text` is, and which block it is.
        let find = |transcripts: &Transcripts, text: &str| {
            let view = transcripts.view(&workset()).expect("a shown view");
            let at = view
                .state
                .blocks
                .iter()
                .position(|block| matches!(&**block, UiBlock::AssistantMessage { text: said, .. } if said == text))
                .expect("the block is shown");
            (at, view.ids[at])
        };
        let (was_at, was) = find(&transcripts, "merged");
        transcripts.seed_rows(helper, &[said(helper, 5, "patch")]);
        transcripts.show(workset(), lead, vec![lead, helper]);
        let (at, now) = find(&transcripts, "merged");
        assert_ne!(at, was_at, "blocks came before it");
        assert_eq!(now, was);
        assert!(matches!(was, BlockId::Said { agent, .. } if agent == lead));
        let (patch_at, patch) = find(&transcripts, "patch");
        let view = transcripts.view(&workset()).unwrap();
        let BlockId::Said {
            at: patch_in_helper,
            ..
        } = patch
        else {
            panic!("the helper's block is its own: {patch:?}");
        };
        assert_eq!(
            view.ids[patch_at - 1],
            BlockId::Heading {
                agent: helper,
                at: patch_in_helper
            },
            "the heading is over the helper's block"
        );
    }

    /// However the agents' rows come, each telling merged from where it
    /// can first move what was shown equals the whole merged afresh: the
    /// same blocks, ids and headings.
    #[test]
    fn a_telling_merged_in_place_is_the_whole_merged_afresh() {
        let third =
            AgentId::from_counter(3, &rho_agent_types::AgentIdDomain(0)).expect("an agent id");
        let agents = [agent(), other(), third];
        // Each agent's rows in its own order, the agents' interleaved in
        // the workset, told to the client in another order.
        let mut seed = 7u64;
        let mut random = |below: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % below
        };
        let mut rows: Vec<Vec<(Wpos, LogEvent)>> = vec![Vec::new(); 3];
        for pos in 0..90 {
            let who = random(3) as usize;
            rows[who].push(said(agents[who], pos, &format!("{pos}")));
        }
        let mut transcripts = Transcripts::default();
        for (agent, rows) in agents.iter().zip(&rows) {
            transcripts.seed_rows(*agent, &rows[..1]);
        }
        transcripts.show(workset(), agents[0], agents.to_vec());
        let mut told = [1, 1, 1];
        while told
            .iter()
            .zip(&rows)
            .any(|(told, rows)| *told < rows.len())
        {
            let who = random(3) as usize;
            let upto = (told[who] + 1 + random(3) as usize).min(rows[who].len());
            if told[who] == upto {
                continue;
            }
            tell(
                &mut transcripts,
                &workset(),
                agents[who],
                &rows[who][told[who]..upto],
            );
            told[who] = upto;
            let mut fresh = View::new(agents[0], agents.to_vec());
            fresh.merge_from(0, &transcripts.store, &transcripts.open);
            let view = &transcripts.views[&workset()];
            assert_eq!(view.ids, fresh.ids, "told {told:?}");
            assert_eq!(view.state.blocks, fresh.state.blocks);
            assert_eq!(view.headings, fresh.headings);
            assert_eq!(view.placed, fresh.placed);
            assert_eq!(view.mentions.agents, fresh.mentions.agents);
        }
    }

    /// A mention is counted by the blocks that make it: it goes when the
    /// last of them does, and the change number moves only when what is
    /// mentioned does.
    #[test]
    fn mentions_go_with_the_last_block_that_makes_them() {
        let delivered = UiBlock::Delivered {
            message: MessageId(ChatSeq(3)),
            text: "handed over".to_owned(),
        };
        let written = UiBlock::MailWritten {
            message: MessageId(ChatSeq(4)),
            version: None,
        };
        let mut mentions = Mentions::default();
        mentions.count(&delivered, true);
        let first = mentions.changed();
        mentions.count(&delivered, true);
        mentions.count(&UiBlock::Responded, true);
        assert_eq!(mentions.changed(), first, "mentioned again, not anew");
        mentions.count(&written, true);
        let second = mentions.changed();
        assert_ne!(second, first);
        mentions.count(&delivered, false);
        assert_eq!(
            mentions.delivered().collect::<Vec<_>>(),
            [MessageId(ChatSeq(3))]
        );
        assert_eq!(mentions.changed(), second);
        mentions.count(&delivered, false);
        assert_eq!(mentions.delivered().count(), 0);
        assert_ne!(mentions.changed(), second);
        assert_eq!(
            mentions.writes().collect::<Vec<_>>(),
            [(MessageId(ChatSeq(4)), None)]
        );
    }
}
