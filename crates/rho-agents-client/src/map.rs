//! The map: every agent this client knows, and the indexes the screens
//! read it through.
//!
//! The cost rule holds here from the first line:
//! **an event costs what it touched plus a lookup, and a read costs what
//! it draws.** That is what the indexes are for, and it is what the map
//! is shaped around rather than something checked afterwards.
//!
//! Per event, for `k` agents changed in a map of `n`:
//!
//! - being told about agents (`told`, `restore`, `tell`) — `k log n` for the
//!   rows and every index that mentions them, plus `k log k` to sort the ones
//!   this client has never seen into the front of the order.
//! - the user's filing (`set_agent_filings`) — `k log n`, and nothing at all
//!   when the filing it is given is the filing already held.
//! - a verdict, an activity, a touch, a life change — one lookup.
//! - a host detaching or starting over — `k log n` in the agents that departed.
//!   Nothing walks the agents that did not.
//!
//! Per read, the reads the screens actually make:
//!
//! - a row's own facts (`agent_facts`, `attention`, `agent_display_label`,
//!   `agent_human_name`, `agent_muted`, …) — one lookup each, so a frame costs
//!   the rows it draws.
//! - `agent_children` — the children, no search; `agent_subtree` — the subtree
//!   it returns, plus sorting it.
//! - `next_agent` — a lookup and the agents it steps over, never a pass over
//!   the map to find where the point is.
//! - `agent_by_tag` — a binary search of one host's agents of one role.
//! - `host_agents` — the host's agents.
//!
//! The one read left that is the whole map is `agent_by_label`, which
//! walks every agent asking what it is called. It answers what the user
//! typed in the minibuffer, once per completion, and it is honest to say
//! so here rather than to index it before anything is slow.
//! `workset_agents` reads only that workset, in creation order;
//! `workset_lead` reads its first member without allocating the others.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use camino::Utf8PathBuf;
use rho_agent_hosts::HostId;
use rho_agent_types::{AgentId, EndpointId};

use crate::fold::{AgentIdentity, MirroredAgent};
use crate::now_ms;
use crate::protocol::worksets::SpecView;

const LABEL_HEADROOM: u64 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentLife {
    Known,
    Live,
}

#[derive(Default)]
struct HostSnapshot {
    name: String,
    machine_seed: u64,
    /// The host's identity, once its agents stream has said hello.
    endpoint: Option<EndpointId>,
    agent_counter: u64,
    /// Whether the host's whole directory has come since this client began
    /// its copy: until then, an agent not held may still be on the host.
    listed: bool,
}

/// The user's own filing of an agent, which lives on the desk and never on
/// the wire: whether they muted it, and the name they gave it after it was
/// running.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentFiling {
    /// The user's mute, which is the desk saying the agent's node is
    /// muted. There is no second way to put an agent away.
    pub muted: bool,
    /// `Property::Name` on the agent's own cell. `None` is an agent the
    /// user has not named, which reads as whatever the runtime titled it.
    pub name: Option<String>,
}

/// An agent as a thread names it: what mail knows of it, which the
/// agents' directory answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Participant {
    /// `name (eng-q9tz)`, or the bare id.
    pub label: String,
    /// Its short code, `eng-q9tz`: what tells two of a thread's agents
    /// apart.
    pub code: String,
    pub runtime: Option<String>,
    pub created_at: Option<rho_agent_types::UnixMs>,
    /// `None` while its host has said nothing of it.
    pub doing: Option<rho_agent_types::Doing>,
    /// Why it stopped, in its host's words, while a failure stopped it.
    pub stopped_because: Option<String>,
    /// The agent that made it, for one another agent made: the user meets
    /// its work in the thread of the work it helps.
    pub parent: Option<AgentId>,
}

/// Uninterpreted chronology a view may read without folding the story
/// itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentFacts {
    /// What its host last said it is doing, `None` while it has said
    /// nothing.
    pub runtime: Option<Heard>,
}

/// What an agent's host last said it is doing, and since when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
    pub state: crate::protocol::transcript::RuntimeState,
    /// When it started doing it, on the host's clock.
    pub since: rho_agent_types::UnixMs,
}

impl Heard {
    pub fn doing(&self) -> rho_agent_types::Doing {
        rho_agent_types::Doing {
            activity: self.state.activity(),
            since: self.since,
        }
    }

    /// Why it stopped, in its host's words, while it is stopped by a
    /// failure: what the user reads to know what to do about it.
    pub fn stopped_because(&self) -> Option<&str> {
        use crate::protocol::transcript::InferenceState;
        match &self.state.inference {
            InferenceState::Failed { error, .. } | InferenceState::Lost { error, .. } => {
                Some(error)
            }
            _ => None,
        }
    }
}

type TagAgents = BTreeMap<HostId, BTreeMap<&'static str, Vec<(String, AgentId)>>>;

/// Where an agent sits in the order the user moves through. Keys are
/// handed out once and never move again: a newly discovered agent takes a
/// key below every key in use, which puts it at the front without
/// renumbering anyone. Two agents that arrive together keep the order they
/// were sorted into.
type OrderKey = i64;

#[derive(Default)]
pub struct AgentMap {
    agents: BTreeMap<AgentId, AgentLife>,
    /// Ephemeral snapshots, never part of the mirror or persisted filing.
    runtime: BTreeMap<AgentId, Heard>,
    /// The mirror: what every agent is.
    mirror: BTreeMap<AgentId, MirroredAgent>,
    /// The user's filing, from the store: muted agents, and what the user
    /// called them.
    filing: BTreeMap<AgentId, AgentFiling>,
    /// Where each agent is currently filed in the `children` and
    /// `tag_agents` indexes. An index has to be told what to remove as well
    /// as what to add, and the fold holds only what the agent is now, so
    /// this holds what it was indexed as. Nothing else reads it.
    indexed_as: BTreeMap<AgentId, (Option<AgentId>, &'static str)>,
    last_active: BTreeMap<AgentId, rho_agent_types::UnixMs>,
    hosts: BTreeMap<HostId, HostSnapshot>,

    // The indexes. Every one of them is kept as the agents that changed
    // are written, never made again from the whole map: an event costs
    // what it touched plus a lookup, and a screen reads what it draws.
    /// Host → its agents. Detaching or resetting a host reads this rather
    /// than walking every agent asking where it came from.
    by_host: BTreeMap<HostId, BTreeSet<AgentId>>,
    agent_hosts: BTreeMap<AgentId, HostId>,
    /// Workset membership in creation order, also used for every work name.
    by_workset: BTreeMap<rho_agent_types::WorksetId, BTreeSet<(rho_agent_types::UnixMs, AgentId)>>,
    agent_worksets: BTreeMap<AgentId, (rho_agent_types::WorksetId, rho_agent_types::UnixMs)>,
    /// Parent → children, in agent-id order. `agent_subtree` runs on every
    /// dashboard row every frame, so it must not scan the map per call.
    children: BTreeMap<AgentId, Vec<AgentId>>,
    /// Host → role prefix → the agents with that prefix, by encoded id.
    /// What `@eng-b8os` is looked up in.
    tag_agents: TagAgents,
    /// The order the user moves through, and each agent's place in it.
    order: BTreeMap<OrderKey, AgentId>,
    order_keys: BTreeMap<AgentId, OrderKey>,
    /// The next key to hand out at the front. Only ever decreases.
    order_front: OrderKey,
    /// The agents a screen will draw, in order: everything not filed away.
    /// `next_agent` steps through this without collecting it.
    visible: BTreeSet<(OrderKey, AgentId)>,
}

impl AgentMap {
    pub fn attach_host(&mut self, host: HostId, name: String) {
        self.hosts.entry(host).or_default().name = name;
    }

    /// A host this client is no longer attached to: everything it told us
    /// goes with it. Returns the agents that departed, so the window can
    /// move the point off one it was in.
    pub fn detach_host(&mut self, host: HostId) -> BTreeSet<AgentId> {
        if self.hosts.remove(&host).is_none() {
            return BTreeSet::new();
        }
        let departed = self.by_host.get(&host).cloned().unwrap_or_default();
        self.forget_agents(&departed);
        for agent_id in &departed {
            self.runtime.remove(agent_id);
        }
        departed
    }

    pub fn host_name(&self, host: HostId) -> &str {
        self.hosts
            .get(&host)
            .map(|h| h.name.as_str())
            .unwrap_or_default()
    }

    pub fn hosts(&self) -> impl Iterator<Item = (HostId, &str)> {
        self.hosts
            .iter()
            .map(|(id, host)| (*id, host.name.as_str()))
    }

    pub fn host_machine_seed(&self, host: HostId) -> u64 {
        self.hosts
            .get(&host)
            .map(|h| h.machine_seed)
            .unwrap_or_default()
    }

    /// The host's identity, which names it to the rest of the world; `None`
    /// before its agents stream has said hello.
    pub fn host_endpoint(&self, host: HostId) -> Option<EndpointId> {
        self.hosts.get(&host).and_then(|h| h.endpoint)
    }

    /// The host's whole directory came: an agent not held now is not on it.
    pub fn set_listed(&mut self, host: HostId) {
        if let Some(snapshot) = self.hosts.get_mut(&host) {
            snapshot.listed = true;
        }
    }

    /// The attached hosts whose directory has not yet come, which may
    /// still hold an agent this client does not.
    pub fn unlisted_hosts(&self) -> Vec<HostId> {
        self.hosts
            .iter()
            .filter(|(_, snapshot)| !snapshot.listed)
            .map(|(host, _)| *host)
            .collect()
    }

    pub fn host_of_agent(&self, agent_id: AgentId) -> Option<HostId> {
        self.agent_hosts.get(&agent_id).copied()
    }

    /// What a host's agents stream says of it when it opens. The agents
    /// come by the directory, not here.
    pub fn set_host_data(
        &mut self,
        host: HostId,
        machine_seed: u64,
        endpoint: EndpointId,
        agent_counter: u64,
    ) {
        let snapshot = self.hosts.entry(host).or_default();
        snapshot.machine_seed = machine_seed;
        snapshot.endpoint = Some(endpoint);
        snapshot.agent_counter = agent_counter;
    }

    /// Drops everything mirrored from a host that is still attached: for
    /// an agent host whose database is not the one this client mirrored.
    pub fn reset_host(&mut self, host: HostId) -> BTreeSet<AgentId> {
        let departed = self.by_host.get(&host).cloned().unwrap_or_default();
        self.forget_agents(&departed);
        departed
    }

    /// The agents named are gone: every table and every index that
    /// mentions one drops it. Costs what departed and a lookup each, not a
    /// pass over the map.
    pub fn forget_agents(&mut self, departed: &BTreeSet<AgentId>) {
        for agent_id in departed {
            self.unindex_agent(*agent_id);
            self.runtime.remove(agent_id);
            self.agents.remove(agent_id);
            self.mirror.remove(agent_id);
            self.filing.remove(agent_id);
            self.last_active.remove(agent_id);
            self.indexed_as.remove(agent_id);
        }
    }

    /// The agents the model folded, as they now stand: what this client
    /// held of each is replaced. The fold is the model thread's, so a
    /// catch-up costs one of these and not one per page.
    ///
    /// Returns the agents that changed.
    pub fn told(&mut self, agents: Vec<MirroredAgent>) -> Vec<AgentId> {
        if agents.is_empty() {
            return Vec::new();
        }
        let mut changed = Vec::new();
        for mirrored in agents {
            let agent_id = mirrored.agent_id();
            self.mirror.insert(agent_id, mirrored);
            self.agents.entry(agent_id).or_insert(AgentLife::Known);
            changed.push(agent_id);
        }
        self.refresh(changed.iter().copied());
        changed
    }

    /// The user's filing of the agents named, from the store: muted, and
    /// what they called them. Nothing on the wire carries either.
    ///
    /// The desk files them all at once, so they are taken all at once: one
    /// rebuild for the lot. Filed one by one, a first desk sync of n agents
    /// cost n rebuilds of n agents. Says whether any filing moved, so that
    /// what is derived from filing is made again only when it did.
    pub fn set_agent_filings(
        &mut self,
        filings: impl IntoIterator<Item = (AgentId, AgentFiling)>,
    ) -> bool {
        let mut moved = Vec::new();
        for (agent_id, filing) in filings {
            if self.filing.get(&agent_id) == Some(&filing) {
                continue;
            }
            self.filing.insert(agent_id, filing);
            moved.push(agent_id);
        }
        if moved.is_empty() {
            return false;
        }
        self.refresh(moved);
        true
    }

    /// Every agent this client knows, folded, in agent-id order.
    pub fn all_mirrored(&self) -> impl ExactSizeIterator<Item = &MirroredAgent> {
        self.mirror.values()
    }

    /// Agents read back from the client's own copy. What the directory
    /// says after replaces them.
    pub fn restore(&mut self, agents: Vec<MirroredAgent>) {
        if agents.is_empty() {
            return;
        }
        let mut restored = Vec::new();
        for mirrored in agents {
            let agent_id = mirrored.agent_id();
            self.mirror.insert(agent_id, mirrored);
            self.agents.entry(agent_id).or_insert(AgentLife::Known);
            restored.push(agent_id);
        }
        self.refresh(restored);
    }

    pub fn mirrored(&self, agent_id: AgentId) -> Option<&MirroredAgent> {
        self.mirror.get(&agent_id)
    }

    pub fn agent_identity(&self, agent_id: AgentId) -> Option<&AgentIdentity> {
        self.mirror
            .get(&agent_id)
            .map(|mirrored| &mirrored.identity)
    }

    /// Every agent mirrored from a host: a read of the index, so it costs
    /// what the host has rather than what the map holds.
    pub fn host_agents(&self, host: HostId) -> Vec<AgentId> {
        self.by_host
            .get(&host)
            .map(|agents| agents.iter().copied().collect())
            .unwrap_or_default()
    }

    /// The agents named have changed: their rows and every index that
    /// mentions them are made again, and nothing else is looked at. Costs
    /// one lookup per index per agent, plus sorting the ones that are new
    /// to the map into the front of the order.
    fn refresh(&mut self, changed: impl IntoIterator<Item = AgentId>) {
        let changed = changed.into_iter().collect::<Vec<_>>();
        if changed.is_empty() {
            return;
        }
        let mut fresh = Vec::new();
        for agent_id in &changed {
            if !self.order_keys.contains_key(agent_id) && self.mirror.contains_key(agent_id) {
                fresh.push(*agent_id);
            }
            self.refresh_row(*agent_id);
        }
        // Agents this client has not seen before go to the front, most
        // recently active first, the way a whole run of them used to be
        // spliced in after a rebuild.
        fresh.sort_by_key(|agent_id| {
            (
                Reverse(self.last_active.get(agent_id).copied().unwrap_or_default()),
                *agent_id,
            )
        });
        self.order_front -= fresh.len() as OrderKey;
        for (offset, agent_id) in fresh.into_iter().enumerate() {
            let key = self.order_front + offset as OrderKey;
            self.order.insert(key, agent_id);
            self.order_keys.insert(agent_id, key);
        }
        for agent_id in changed {
            self.reindex_visibility(agent_id);
        }
    }

    /// One agent's row, and the indexes that depend on what the row says:
    /// which host it is on, whose child it is, what it is tagged.
    fn refresh_row(&mut self, agent_id: AgentId) {
        let Some(mirrored) = self.mirror.get(&agent_id) else {
            return;
        };
        let host = mirrored.host;
        let identity = &mirrored.identity;
        let last_active = identity.entry.created_at;
        let now = (identity.parent(), identity.handle_prefix());
        let workset = identity.entry.workset;
        if self.agent_worksets.get(&agent_id) != Some(&(workset, last_active)) {
            self.unindex_workset(agent_id);
            self.by_workset
                .entry(workset)
                .or_default()
                .insert((last_active, agent_id));
            self.agent_worksets.insert(agent_id, (workset, last_active));
        }
        self.agents.entry(agent_id).or_insert(AgentLife::Known);
        let active = self
            .last_active
            .entry(agent_id)
            .or_insert(rho_agent_types::UnixMs(0));
        *active = (*active).max(last_active);

        let was = self.indexed_as.get(&agent_id).copied();
        let moved_host = self.agent_hosts.insert(agent_id, host) != Some(host);
        if moved_host {
            self.by_host.retain(|owner, agents| {
                if *owner != host {
                    agents.remove(&agent_id);
                }
                !agents.is_empty()
            });
            self.by_host.entry(host).or_default().insert(agent_id);
        }
        if was.map(|(parent, _)| parent) != Some(now.0) {
            if let Some(parent) = was.and_then(|(parent, _)| parent) {
                self.remove_child(parent, agent_id);
            }
            if let Some(parent) = now.0 {
                let children = self.children.entry(parent).or_default();
                if let Err(at) = children.binary_search(&agent_id) {
                    children.insert(at, agent_id);
                }
            }
        }
        if was.map(|(_, tag)| tag) != Some(now.1) || moved_host {
            if let Some((_, tag)) = was {
                self.untag(agent_id, tag);
            }
            let tagged = self
                .tag_agents
                .entry(host)
                .or_default()
                .entry(now.1)
                .or_default();
            let entry = (agent_id.encoded(), agent_id);
            if let Err(at) = tagged.binary_search_by(|held| held.0.cmp(&entry.0)) {
                tagged.insert(at, entry);
            }
        }
        self.indexed_as.insert(agent_id, now);
    }

    /// Whether a screen draws this agent at all: the user's filing is the
    /// only thing that says so, and moving through the map reads it.
    fn reindex_visibility(&mut self, agent_id: AgentId) {
        let Some(key) = self.order_keys.get(&agent_id).copied() else {
            return;
        };
        let entry = (key, agent_id);
        if self.agent_muted(agent_id) {
            self.visible.remove(&entry);
        } else {
            self.visible.insert(entry);
        }
    }

    /// Everything an agent is in, dropped: for one that has departed.
    fn unindex_agent(&mut self, agent_id: AgentId) {
        self.unindex_workset(agent_id);
        if let Some(host) = self.agent_hosts.remove(&agent_id)
            && let Some(agents) = self.by_host.get_mut(&host)
        {
            agents.remove(&agent_id);
            if agents.is_empty() {
                self.by_host.remove(&host);
            }
        }
        if let Some((parent, tag)) = self.indexed_as.remove(&agent_id) {
            if let Some(parent) = parent {
                self.remove_child(parent, agent_id);
            }
            self.untag(agent_id, tag);
        }
        self.children.remove(&agent_id);
        if let Some(key) = self.order_keys.remove(&agent_id) {
            self.order.remove(&key);
            self.visible.remove(&(key, agent_id));
        }
    }

    fn unindex_workset(&mut self, agent_id: AgentId) {
        if let Some((workset, created_at)) = self.agent_worksets.remove(&agent_id)
            && let Some(members) = self.by_workset.get_mut(&workset)
        {
            members.remove(&(created_at, agent_id));
            if members.is_empty() {
                self.by_workset.remove(&workset);
            }
        }
    }

    fn remove_child(&mut self, parent: AgentId, child: AgentId) {
        if let Some(children) = self.children.get_mut(&parent) {
            children.retain(|held| *held != child);
            if children.is_empty() {
                self.children.remove(&parent);
            }
        }
    }

    fn untag(&mut self, agent_id: AgentId, tag: &'static str) {
        for roles in self.tag_agents.values_mut() {
            if let Some(tagged) = roles.get_mut(tag) {
                tagged.retain(|held| held.1 != agent_id);
            }
        }
    }

    pub fn touch_agent(&mut self, agent_id: AgentId) {
        self.last_active
            .insert(agent_id, rho_agent_types::UnixMs(now_ms()));
    }
    pub fn agent_subtree(&self, agent_id: AgentId) -> Vec<AgentId> {
        // Hidden agents are excluded from the result but still walked,
        // so descendants behind a muted intermediate are found.
        let mut seen = BTreeSet::from([agent_id]);
        let mut queue = vec![agent_id];
        let mut descendants = Vec::new();
        while let Some(cursor) = queue.pop() {
            for child in self.children.get(&cursor).map_or(&[][..], Vec::as_slice) {
                if seen.insert(*child) {
                    queue.push(*child);
                    if !self.agent_muted(*child) {
                        descendants.push(*child);
                    }
                }
            }
        }
        // Callers see members in summary order, which is agent-id order.
        descendants.sort_unstable();
        let mut result = vec![agent_id];
        result.extend(descendants);
        result
    }

    /// Direct children in stable summary order. Unlike `agent_subtree`, this
    /// preserves the runtime hierarchy and includes muted agents so a full
    /// tree never silently rewrites its ancestry.
    pub fn agent_children(&self, agent_id: AgentId) -> &[AgentId] {
        self.children.get(&agent_id).map_or(&[][..], Vec::as_slice)
    }

    pub fn agent_id_label(&self, agent_id: AgentId) -> String {
        self.agent_id_label_on_host(agent_id, self.host_of_agent(agent_id))
    }

    /// The start receipt names the host before its directory names the agent.
    pub fn agent_id_label_on_host(&self, agent_id: AgentId, host: Option<HostId>) -> String {
        let label = self.agent_code_on_host(agent_id, host);
        match host.filter(|_| self.hosts.len() > 1) {
            Some(h) => format!("{}/{label}", self.host_name(h)),
            None => label,
        }
    }

    /// The agent's short code, `eng-q9tz`, without its host: what tells
    /// two agents of one workset apart.
    pub fn agent_code(&self, agent_id: AgentId) -> String {
        self.agent_code_on_host(agent_id, self.host_of_agent(agent_id))
    }

    fn agent_code_on_host(&self, agent_id: AgentId, host: Option<HostId>) -> String {
        let counter = host
            .and_then(|h| self.hosts.get(&h))
            .map(|h| h.agent_counter)
            .unwrap_or_else(|| {
                self.hosts
                    .values()
                    .map(|h| h.agent_counter)
                    .max()
                    .unwrap_or_default()
            });
        let len = prefix_id::uniform_prefix_len(counter, LABEL_HEADROOM).max(4);
        let prefix = self
            .agent_identity(agent_id)
            .map(AgentIdentity::handle_prefix)
            .unwrap_or("eng");
        format!("{prefix}-{}", &agent_id.encoded()[..len])
    }
    /// Resolves a bare desk tag (`eng-x7y2`) to the unique matching agent on
    /// `host`. Prefixes written when the id space was smaller keep resolving
    /// for as long as they stay unambiguous.
    pub fn agent_by_tag(&self, host: HostId, label: &str) -> Option<AgentId> {
        let (role_prefix, encoded_prefix) = label.split_once('-')?;
        let agents = self.tag_agents.get(&host)?.get(role_prefix)?;
        let start = agents.partition_point(|(encoded, _)| encoded.as_str() < encoded_prefix);
        let found = agents.get(start)?.1;
        agents[start]
            .0
            .starts_with(encoded_prefix)
            .then_some(found)
            .filter(|_| {
                !agents
                    .get(start + 1)
                    .is_some_and(|(encoded, _)| encoded.starts_with(encoded_prefix))
            })
    }

    /// The directory the agent works in, as the agent sees it.
    pub fn working_directory(&self, agent_id: AgentId) -> Option<Utf8PathBuf> {
        self.agent_place(agent_id).map(|place| place.cwd)
    }
    /// Where the agent works.
    pub fn agent_place(&self, agent_id: AgentId) -> Option<rho_agent_types::Place> {
        self.agent_identity(agent_id).map(AgentIdentity::place)
    }
    /// The agents of a workset, the one it started with first.
    pub fn workset_agents(&self, workset: rho_agent_types::WorksetId) -> Vec<AgentId> {
        self.by_workset
            .get(&workset)
            .into_iter()
            .flatten()
            .map(|(_, agent)| *agent)
            .collect()
    }

    /// How many agents share a workset, without copying its membership.
    pub fn workset_agent_count(&self, workset: rho_agent_types::WorksetId) -> usize {
        self.by_workset.get(&workset).map_or(0, BTreeSet::len)
    }

    /// The agent the agent's workset is named after: the one it started
    /// with.
    pub fn workset_lead(&self, agent_id: AgentId) -> Option<AgentId> {
        let workset = self.agent_workset(agent_id)?;
        self.by_workset
            .get(&workset)?
            .first()
            .map(|(_, agent)| *agent)
    }

    /// The agent a scope's transcript is headed by, and every agent it
    /// shows, the lead first; `None` while none is known.
    pub fn scope_agents(
        &self,
        scope: crate::transcripts::Scope,
    ) -> Option<(AgentId, Vec<AgentId>)> {
        let agents = match scope {
            crate::transcripts::Scope::Workset(workset) => self.workset_agents(workset),
            crate::transcripts::Scope::Agent(agent) => self
                .mirrored(agent)
                .map(|_| vec![agent])
                .unwrap_or_default(),
        };
        Some((*agents.first()?, agents))
    }

    /// The workset a scope is the work of.
    pub fn scope_workset(
        &self,
        scope: crate::transcripts::Scope,
    ) -> Option<rho_agent_types::WorksetId> {
        match scope {
            crate::transcripts::Scope::Workset(workset) => Some(workset),
            crate::transcripts::Scope::Agent(agent) => self.agent_workset(agent),
        }
    }

    /// The workset the agent is in.
    pub fn agent_workset(&self, agent_id: AgentId) -> Option<rho_agent_types::WorksetId> {
        self.agent_identity(agent_id)
            .map(|identity| identity.entry.workset)
    }
    /// What the agent runs on.
    pub fn agent_spec(&self, agent_id: AgentId) -> Option<&SpecView> {
        self.agent_identity(agent_id)
            .map(|identity| &identity.entry.spec)
    }
    pub fn agent_parent(&self, agent_id: AgentId) -> Option<AgentId> {
        self.agent_identity(agent_id)
            .and_then(AgentIdentity::parent)
    }
    /// The user manages this agent: the policy that made it said it is
    /// user-facing. Any other agent works for an agent: it is not dealt,
    /// not on Home, not in the running list, and not in Find, and its
    /// waiting reaches the user through its parent's card. Filing is
    /// placement and says nothing about it.
    pub fn owned_by_user(&self, agent_id: AgentId) -> bool {
        self.agent_identity(agent_id)
            .is_some_and(AgentIdentity::user_facing)
    }
    /// The user muted this agent: they said "not this one", and nothing
    /// the agent does takes that back. Every list that draws agents asks
    /// this and leaves it out.
    pub fn agent_muted(&self, agent_id: AgentId) -> bool {
        self.filing
            .get(&agent_id)
            .is_some_and(|filing| filing.muted)
    }
    pub fn agent_last_active(&self, agent_id: AgentId) -> Option<rho_agent_types::UnixMs> {
        self.last_active.get(&agent_id).copied()
    }
    /// What a thread of the host with this identity calls `agent` and
    /// what it is doing, and `None` once the agent is gone. A host not
    /// attached keeps every agent of its threads, by id, saying nothing
    /// of what they do.
    pub fn participant(&self, endpoint: EndpointId, agent: AgentId) -> Option<Participant> {
        let attached = self
            .hosts()
            .map(|(host, _)| host)
            .find(|host| self.host_endpoint(*host) == Some(endpoint));
        let Some(host) = attached else {
            return Some(Participant {
                label: agent.encoded(),
                code: agent.encoded(),
                runtime: None,
                created_at: None,
                doing: None,
                stopped_because: None,
                parent: None,
            });
        };
        let entry = self.mirrored(agent).filter(|entry| entry.host == host)?;
        let heard = self.agent_facts(agent).runtime;
        Some(Participant {
            label: self.agent_display_label(agent),
            code: self.agent_code(agent),
            runtime: Some(entry.identity.entry.spec.runtime_label()),
            created_at: Some(entry.identity.entry.created_at),
            doing: heard.as_ref().map(Heard::doing),
            stopped_because: heard
                .as_ref()
                .and_then(Heard::stopped_because)
                .map(str::to_owned),
            parent: entry.identity.parent(),
        })
    }

    /// What the host last said of the agent; nothing for an agent the
    /// directory has not named.
    pub fn agent_facts(&self, agent_id: AgentId) -> AgentFacts {
        if !self.mirror.contains_key(&agent_id) {
            return AgentFacts::default();
        }
        AgentFacts {
            runtime: self.runtime.get(&agent_id).cloned(),
        }
    }
    /// What the agent is called: the name the user gave it if they gave
    /// one, else what the runtime titled it. A name is the user saying
    /// which agent this is; a title is a guess from the first thing said
    /// to it, so the name wins.
    pub fn agent_display_name(&self, agent_id: AgentId) -> Option<&str> {
        self.filing
            .get(&agent_id)
            .and_then(|filing| filing.name.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| self.mirror.get(&agent_id).and_then(MirroredAgent::title))
    }
    /// What a short mention calls an agent: its name, or its id when it
    /// has none.
    pub fn agent_short_label(&self, agent_id: AgentId) -> String {
        self.agent_display_name(agent_id)
            .map_or_else(|| self.agent_id_label(agent_id), str::to_owned)
    }
    pub fn agent_display_label(&self, agent_id: AgentId) -> String {
        let id = self.agent_id_label(agent_id);
        self.agent_display_name(agent_id)
            .filter(|n| !n.trim().is_empty())
            .map_or_else(|| id.clone(), |n| format!("{n} ({id})"))
    }
    pub fn agent_human_name(&self, agent_id: AgentId) -> String {
        let Some(identity) = self.agent_identity(agent_id) else {
            return "Untitled agent".into();
        };
        if let Some(name) = self.agent_display_name(agent_id) {
            return name.into();
        }
        if identity.is_advisor() {
            "Advisor".into()
        } else {
            "Engineer".into()
        }
    }

    pub fn mark_known(&mut self, agent_id: AgentId) {
        if let std::collections::btree_map::Entry::Vacant(entry) = self.agents.entry(agent_id) {
            entry.insert(AgentLife::Known);
        }
    }
    pub fn set_runtime(&mut self, agent_id: AgentId, heard: Heard) -> bool {
        self.runtime.insert(agent_id, heard.clone()).as_ref() != Some(&heard)
    }

    pub fn clear_host_runtime(&mut self, host: HostId) {
        let agents = self.by_host.get(&host).cloned().unwrap_or_default();
        for agent_id in agents {
            self.runtime.remove(&agent_id);
        }
    }

    pub fn mark_live(&mut self, agent_id: AgentId) -> bool {
        let previous = self.agents.insert(agent_id, AgentLife::Live);
        previous != Some(AgentLife::Live)
    }
    pub fn mark_not_live(&mut self, agent_id: AgentId) {
        self.runtime.remove(&agent_id);
        self.agents.insert(agent_id, AgentLife::Known);
    }
    /// The agent `delta` steps from the one the user is in, through the
    /// agents a screen draws, wrapping at either end. Where the point is
    /// belongs to the window, so it is handed in rather than kept here.
    ///
    /// Each step is a lookup in the order, so a press costs what it moves
    /// over and not what exists.
    pub fn next_agent(&self, selected: Option<AgentId>, delta: isize) -> Option<AgentId> {
        let first = self.visible.iter().next().copied()?;
        let last = self.visible.iter().next_back().copied()?;
        let Some(mut at) = selected
            .and_then(|agent_id| Some((*self.order_keys.get(&agent_id)?, agent_id)))
            .filter(|entry| self.visible.contains(entry))
        else {
            return Some(if delta < 0 { last.1 } else { first.1 });
        };
        for _ in 0..delta.unsigned_abs() {
            at = if delta < 0 {
                self.visible
                    .range(..at)
                    .next_back()
                    .copied()
                    .unwrap_or(last)
            } else {
                self.visible
                    .range((std::ops::Bound::Excluded(at), std::ops::Bound::Unbounded))
                    .next()
                    .copied()
                    .unwrap_or(first)
            };
        }
        Some(at.1)
    }
    pub fn agent_by_label(&self, label: &str) -> Option<AgentId> {
        let label = label.strip_prefix('@').unwrap_or(label);
        let exact = self.agents.keys().copied().find(|id| {
            self.agent_id_label(*id) == label
                || self
                    .agent_display_name(*id)
                    .is_some_and(|n| n.eq_ignore_ascii_case(label))
        });
        if exact.is_some() || label.contains('/') {
            return exact;
        }
        let mut matches = self
            .agents
            .keys()
            .copied()
            .filter(|id| self.agent_id_label(*id).rsplit('/').next() == Some(label));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
    pub fn known_agents(&self) -> impl Iterator<Item = &AgentId> {
        self.agents.keys()
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{AgentIdDomain, UnixMs, WorksetKind, props};

    use super::*;
    use crate::protocol::transcript::RuntimeKind;
    use crate::protocol::worksets::AgentEntry;

    /// An agent this client does not hold may still be on a host that has
    /// not listed its agents; once every host has, it is on none.
    #[test]
    fn only_hosts_that_have_not_listed_may_still_hold_an_agent() {
        let mut map = AgentMap::default();
        map.attach_host(HostId(0), "rho".into());
        map.attach_host(HostId(1), "lab".into());
        assert_eq!(map.unlisted_hosts(), [HostId(0), HostId(1)]);
        map.set_listed(HostId(1));
        assert_eq!(map.unlisted_hosts(), [HostId(0)]);
        // A host attached again starts unlisted.
        map.detach_host(HostId(1));
        map.attach_host(HostId(1), "lab".into());
        assert_eq!(map.unlisted_hosts(), [HostId(0), HostId(1)]);
        map.set_listed(HostId(0));
        map.set_listed(HostId(1));
        assert!(map.unlisted_hosts().is_empty());
    }

    fn agent(nth: u64) -> AgentId {
        AgentId::from_counter(nth, &AgentIdDomain(0)).unwrap()
    }

    /// An agent as the directory names it: the user's unless it has a
    /// parent.
    fn named(nth: u64, parent: Option<AgentId>, at: u64) -> MirroredAgent {
        let mut spec_props = Props::new();
        if let Some(parent) = parent {
            spec_props.insert(props::PARENT.into(), parent.encoded());
        }
        MirroredAgent::new(
            HostId::default(),
            AgentIdentity {
                entry: AgentEntry {
                    agent: agent(nth),
                    workset: "0123456789ab".parse().unwrap(),
                    spec: SpecView {
                        runtime: RuntimeKind::Rho,
                        model: "sol".into(),
                        effort: "medium".into(),
                        props: spec_props,
                    },
                    created_at: UnixMs(at),
                },
                kind: WorksetKind::Isolated,
            },
        )
    }

    #[test]
    fn workset_members_follow_restore_changes_and_host_removal() {
        let mut map = AgentMap::default();
        let mut one = named(1, None, 20);
        let mut two = named(2, None, 10);
        let workset = one.identity.entry.workset;
        let other = "abcdef012345".parse().unwrap();
        two.host = HostId(1);
        map.restore(vec![one.clone(), two.clone(), named(3, None, 10)]);
        let mut tied = vec![agent(2), agent(3)];
        tied.sort();
        let mut expected = tied.clone();
        expected.push(agent(1));
        assert_eq!(map.workset_agents(workset), expected);
        assert_eq!(map.workset_agent_count(workset), 3);
        assert_eq!(map.workset_lead(agent(1)), Some(tied[0]));
        one.identity.entry.created_at = UnixMs(5);
        map.told(vec![one.clone()]);
        assert_eq!(map.workset_lead(agent(2)), Some(agent(1)));
        one.identity.entry.workset = other;
        map.told(vec![one]);
        assert_eq!(map.workset_agents(workset), tied);
        assert_eq!(map.workset_agents(other), [agent(1)]);
        map.reset_host(HostId(1));
        assert_eq!(map.workset_lead(agent(3)), Some(agent(3)));
        map.forget_agents(&BTreeSet::from([agent(1), agent(3)]));
        assert!(map.workset_agents(workset).is_empty());
        assert!(map.workset_agents(other).is_empty());
        assert_eq!(map.workset_agent_count(workset), 0);
        assert_eq!(map.workset_agent_count(other), 0);
        assert_eq!(map.workset_lead(agent(1)), None);
    }

    #[test]
    fn workset_name_lookup_with_a_large_directory() {
        let mut map = AgentMap::default();
        let mut rows = Vec::new();
        for n in 1..=4000 {
            let mut row = named(n, None, n);
            row.identity.entry.workset = format!("{n:012x}").parse().unwrap();
            rows.push(row);
        }
        map.restore(rows);
        let started = std::time::Instant::now();
        for n in 1..=4000 {
            assert_eq!(map.workset_lead(agent(n)), Some(agent(n)));
        }
        eprintln!(
            "4000 workset name lookups among 4000 agents: {:?}",
            started.elapsed()
        );
    }

    type Props = rho_agent_types::Props;

    #[test]
    fn runtime_status_is_live_and_disconnect_clears_it() {
        use crate::protocol::transcript::RuntimeState;
        let host = HostId::default();
        let mut map = AgentMap::default();
        map.told(vec![named(1, None, 1)]);
        // No host has said anything yet.
        assert!(map.agent_facts(agent(1)).runtime.is_none());
        // A connected host that says nothing of an agent says nothing.
        map.set_host_data(host, 0, EndpointId([0; 32]), 1);
        assert!(map.agent_facts(agent(1)).runtime.is_none());
        map.set_runtime(
            agent(1),
            Heard {
                state: RuntimeState {
                    running_tasks: 2,
                    ..Default::default()
                },
                since: rho_agent_types::UnixMs(7),
            },
        );
        assert_eq!(
            map.agent_facts(agent(1))
                .runtime
                .map(|heard| (heard.state.running_tasks, heard.since)),
            Some((2, rho_agent_types::UnixMs(7)))
        );
        map.clear_host_runtime(host);
        assert!(map.agent_facts(agent(1)).runtime.is_none());
    }

    /// An agent is the user's unless another agent made it.
    #[test]
    fn an_agent_is_the_users_unless_an_agent_made_it() {
        let mut registry = AgentMap::default();
        registry.set_host_data(HostId::default(), 0, EndpointId([0; 32]), 3);
        registry.told(vec![named(1, None, 1), named(2, Some(agent(1)), 2)]);

        assert!(registry.owned_by_user(agent(1)));
        assert!(!registry.owned_by_user(agent(2)));
        assert_eq!(registry.agent_parent(agent(2)), Some(agent(1)));
        assert_eq!(registry.agent_children(agent(1)), [agent(2)]);
    }

    /// The desk files every agent in one go, so the registry rebuilds once.
    #[test]
    fn filing_a_whole_desk_rebuilds_once() {
        let mut registry = AgentMap::default();
        let agents = (1..=32).map(agent).collect::<Vec<_>>();
        for agent_id in &agents {
            registry.mark_known(*agent_id);
        }
        let filings = agents
            .iter()
            .map(|agent_id| {
                (
                    *agent_id,
                    AgentFiling {
                        muted: true,
                        ..AgentFiling::default()
                    },
                )
            })
            .collect::<Vec<_>>();
        assert!(registry.set_agent_filings(filings.clone()));
        assert!(!registry.set_agent_filings(filings));
    }

    /// An agent was last active when it was made, or when the user last
    /// touched it, whichever is later: the directory saying it again does
    /// not move it back.
    #[test]
    fn an_agent_is_active_from_when_it_was_made() {
        let host = HostId::default();
        let mut registry = AgentMap::default();
        registry.set_host_data(host, 0, EndpointId([0; 32]), 1);
        assert_eq!(registry.told(vec![named(1, None, 5)]), [agent(1)]);
        assert_eq!(registry.host_of_agent(agent(1)), Some(host));
        assert_eq!(registry.agent_last_active(agent(1)), Some(UnixMs(5)));
        registry.touch_agent(agent(1));
        let touched = registry.agent_last_active(agent(1)).unwrap();
        assert!(touched > UnixMs(5), "a touch is now");
        registry.told(vec![named(1, None, 5)]);
        assert_eq!(registry.agent_last_active(agent(1)), Some(touched));

        registry.reset_host(host);
        assert_eq!(registry.all_mirrored().len(), 0);
        assert_eq!(registry.agent_last_active(agent(1)), None);
    }

    /// Labels read the preset: an advisor is `adv-`, anything else `eng-`,
    /// and the label finds the agent again.
    #[test]
    fn a_label_reads_the_preset() {
        let host = HostId::default();
        let mut map = AgentMap::default();
        map.set_host_data(host, 0, EndpointId([0; 32]), 3);
        let mut advisor = named(2, None, 2);
        advisor
            .identity
            .entry
            .spec
            .props
            .insert(crate::fold::PRESET.into(), "advisor".into());
        map.told(vec![named(1, None, 1), advisor]);
        let engineer = map.agent_id_label(agent(1));
        let advisor = map.agent_id_label(agent(2));
        assert!(engineer.starts_with("eng-"), "{engineer}");
        assert!(advisor.starts_with("adv-"), "{advisor}");
        assert_eq!(map.agent_by_tag(host, &advisor), Some(agent(2)));
        assert_eq!(map.agent_human_name(agent(2)), "Advisor");
    }

    /// The order is what the user moves through, and it is handed out
    /// once: an agent that arrives later goes to the front and moves
    /// nobody, and one that arrives again does not move at all.
    #[test]
    fn the_order_puts_the_newest_first_and_leaves_the_rest_where_they_were() {
        let mut map = AgentMap::default();
        map.set_host_data(HostId::default(), 0, EndpointId([0; 32]), 3);
        map.told(vec![named(1, None, 10)]);
        map.told(vec![named(2, None, 20)]);
        assert_eq!(map.next_agent(None, 1), Some(agent(2)));
        assert_eq!(map.next_agent(Some(agent(2)), 1), Some(agent(1)));
        assert_eq!(map.next_agent(Some(agent(1)), 1), Some(agent(2)));
        assert_eq!(map.next_agent(Some(agent(2)), -1), Some(agent(1)));
        assert_eq!(map.next_agent(None, -1), Some(agent(1)));

        map.told(vec![named(3, None, 30)]);
        assert_eq!(map.next_agent(None, 1), Some(agent(3)));
        assert_eq!(map.next_agent(Some(agent(3)), 1), Some(agent(2)));

        map.told(vec![named(1, None, 40)]);
        assert_eq!(map.next_agent(None, 1), Some(agent(3)));
        assert_eq!(map.next_agent(Some(agent(3)), 1), Some(agent(2)));
    }

    #[test]
    fn a_filed_agent_is_stepped_over_and_comes_back_in_place() {
        let mut map = AgentMap::default();
        map.set_host_data(HostId::default(), 0, EndpointId([0; 32]), 3);
        for (nth, at) in [(1, 10), (2, 20), (3, 30)] {
            map.told(vec![named(nth, None, at)]);
        }
        assert_eq!(map.next_agent(Some(agent(3)), 1), Some(agent(2)));
        assert!(map.set_agent_filings([(
            agent(2),
            AgentFiling {
                muted: true,
                ..AgentFiling::default()
            },
        )]));
        assert_eq!(map.next_agent(Some(agent(3)), 1), Some(agent(1)));
        assert_eq!(map.next_agent(Some(agent(2)), 1), Some(agent(3)));
        assert!(map.set_agent_filings([(agent(2), AgentFiling::default())]));
        assert_eq!(map.next_agent(Some(agent(3)), 1), Some(agent(2)));
    }

    /// The indexes say the same after a change as they would if made from
    /// scratch: a child reparented, an agent gone, a host reset.
    #[test]
    fn the_indexes_follow_what_changed() {
        let host = HostId::default();
        let mut map = AgentMap::default();
        map.set_host_data(host, 0, EndpointId([0; 32]), 3);
        map.told(vec![
            named(1, None, 10),
            named(2, Some(agent(1)), 20),
            named(3, Some(agent(1)), 30),
        ]);
        let mut children = vec![agent(2), agent(3)];
        children.sort_unstable();
        assert_eq!(map.agent_children(agent(1)), children);
        assert_eq!(
            map.agent_subtree(agent(1)),
            [vec![agent(1)], children.clone()].concat()
        );
        // Reparented by a changed spec.
        map.told(vec![named(3, Some(agent(2)), 30)]);
        assert_eq!(map.agent_children(agent(1)), [agent(2)]);
        assert_eq!(map.agent_children(agent(2)), [agent(3)]);

        let handle = map.agent_id_label(agent(2));
        assert_eq!(map.agent_by_tag(host, &handle), Some(agent(2)));
        map.forget_agents(&BTreeSet::from([agent(2)]));
        assert_eq!(map.agent_by_tag(host, &handle), None);
        assert!(map.agent_children(agent(2)).is_empty());

        let departed = map.reset_host(host);
        assert_eq!(departed.len(), 2);
        assert_eq!(map.all_mirrored().len(), 0);
        assert_eq!(map.host_agents(host), []);
        assert_eq!(map.next_agent(None, 1), None);
    }
}
