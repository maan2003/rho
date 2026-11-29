//! The agents as this window holds them: the directory, the open
//! transcripts and what waits for the user's word, fed by every host's
//! agents session and git stream. Nothing here draws.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_agent_hosts::git::GitStreams;
use rho_agent_hosts::hosts::HostStatus;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agent_types::{AgentId, EndpointId, MessageId};
use rho_agents_client::AgentMap;
use rho_agents_client::model::{AgentsClient, ModelEvent, ModelMsg};
use rho_agents_client::quota::Quotas;
use rho_agents_client::remote::AgentsLink;
use rho_agents_client::runtimes::{Heard, Runtimes};
use rho_agents_client::state::UiAgentState;
use rho_agents_client::transcripts::{Scope, TranscriptFrame, Transcripts};
use rho_chat::git::GitAsks;

/// What the agents system keeps beside the directory.
pub struct Agents {
    client: AgentsClient,
    pub transcripts: Transcripts,
    links: HashMap<HostId, Link>,
    /// How many screens show each scope: a scope shown nowhere is not
    /// followed.
    shown: HashMap<Scope, usize>,
    /// Where a transcript opened at a message lands, until it has.
    landing: HashMap<Scope, Landing>,
}

/// A message a transcript is to open at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landing {
    pub endpoint: EndpointId,
    pub mail: MessageId,
    pub reread: Reread,
}

/// How far the host has read the writer's log again for a landing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reread {
    /// Asked once the transcript is followed: a read asked of an agent
    /// not followed ends at once, with nothing read.
    Due,
    Asked,
    /// Read: if the step is not there now, the transcript does not
    /// record it.
    Read,
}

/// The agents, as every part of this crate holds them. The directory is
/// a signal of its own, which other systems read
/// (`frame.published::<Signal<AgentMap>>()`); so are the requests that
/// wait for the user.
#[derive(Clone, Copy)]
pub struct Model {
    pub agents: Signal<Agents>,
    pub map: Signal<AgentMap>,
    pub asks: Signal<GitAsks>,
    /// Each host's account and quota, as its session last said; the
    /// desk's usage chart reads it.
    pub quotas: Signal<Quotas>,
    /// What each agent's runtime was last heard doing: apart from the
    /// directory, as it changes on every step an agent takes.
    pub runtimes: Signal<Runtimes>,
}

impl Model {
    /// The model, and the pumps that feed it, in the scope that calls
    /// this (the window's root).
    pub fn start(frame: rho_gui_frame::Frame) -> Self {
        let (client, mut events) = AgentsClient::spawn();
        let (streams, mut git_events) = GitStreams::new();
        let model = Self {
            agents: Signal::new(Agents {
                client,
                transcripts: Transcripts::default(),
                links: HashMap::new(),
                shown: HashMap::new(),
                landing: HashMap::new(),
            }),
            map: Signal::new(AgentMap::default()),
            asks: Signal::new(GitAsks::new(streams)),
            quotas: Signal::new(Quotas::default()),
            runtimes: Signal::new(Runtimes::default()),
        };
        spawn(async move {
            while let Some(ModelEvent { host, msg }) = events.next().await {
                model.heard(host, msg);
            }
        });
        spawn(async move {
            while let Some(event) = git_events.next().await {
                let name = frame
                    .hosts()
                    .into_iter()
                    .find(|view| view.id == event.host)
                    .map_or_else(|| event.host.to_string(), |view| view.name);
                let mut asks = model.asks;
                let heard = asks.write().heard(event, &name);
                if let rho_chat::git::Heard::Echo(words, _) = heard {
                    frame.echo(words);
                }
            }
        });
        model
    }

    /// The streams a host carries for the agents: its agents session and
    /// its git provider.
    pub fn streams(&self, host: HostId, name: &str, link: &Link) -> Vec<Arc<dyn HostStream>> {
        let (mut agents, mut map) = (self.agents, self.map);
        let mut agents = agents.write();
        agents.links.insert(host, link.clone());
        map.write().attach_host(host, name.to_owned());
        agents.client.attach_host(host, name.to_owned());
        vec![
            agents.client.stream(host),
            self.asks.peek().streams.stream(host),
        ]
    }

    pub fn detached(&self, host: HostId) {
        let (mut agents, mut map, mut asks) = (self.agents, self.map, self.asks);
        let mut agents = agents.write();
        agents.client.detach_host(host);
        agents.links.remove(&host);
        asks.write().forget_host(host);
        let mut quotas = self.quotas;
        quotas.write().forget(host);
        let departed = map.write().detach_host(host);
        for agent in &departed {
            agents.transcripts.forget(*agent);
        }
        let mut runtimes = self.runtimes;
        runtimes.write().forget(departed);
    }

    /// One thing the model thread heard from a host.
    fn heard(&self, host: HostId, msg: ModelMsg) {
        let (mut agents, mut map, mut runtimes) = (self.agents, self.map, self.runtimes);
        match msg {
            ModelMsg::Loaded { agents: loaded, .. } => {
                let mut agents = agents.write();
                let mut map = map.write();
                for agent in map.host_agents(host) {
                    agents.transcripts.forget(agent);
                }
                runtimes.write().forget(map.reset_host(host));
                map.restore(loaded);
                agents.refresh(&map);
            }
            ModelMsg::Changed { agents: changed } => {
                if map.write().told(changed).is_empty() {
                    return;
                }
                agents.write().refresh(&map.peek());
            }
            ModelMsg::Deleted { agents: gone } => {
                let mut agents = agents.write();
                for agent in &gone {
                    agents.transcripts.forget(*agent);
                }
                map.write().forget_agents(&gone);
                agents.refresh(&map.peek());
                runtimes.write().forget(gone);
            }
            ModelMsg::Listed => map.write().set_listed(host),
            ModelMsg::Rows { agent_id, rows } => {
                let mut agents = agents.write();
                if let Some(delta) = agents.transcripts.refold(agent_id, &rows) {
                    agents
                        .transcripts
                        .apply(agent_id, TranscriptFrame::Folded(delta));
                }
            }
            ModelMsg::Opened {
                agent_id,
                fold,
                reading,
            } => {
                let mut agents = agents.write();
                if agents.transcripts.seed(agent_id, fold, reading).is_none() {
                    return;
                }
                if let Some(heard) = runtimes.peek().get(agent_id) {
                    agents
                        .transcripts
                        .apply(agent_id, TranscriptFrame::Runtime(heard.state.clone()));
                }
            }
            ModelMsg::Read {
                agent_id,
                inspection,
                fold,
            } => {
                let mut agents = agents.write();
                if let Some(mail) = inspection {
                    for landing in agents.landing.values_mut() {
                        if landing.mail == mail && landing.reread == Reread::Asked {
                            landing.reread = Reread::Read;
                        }
                    }
                }
                if let Some(fold) = fold
                    && let Some(state) = agents.transcripts.reread(agent_id, fold)
                {
                    agents
                        .transcripts
                        .apply(agent_id, TranscriptFrame::Fold(state));
                }
            }
            ModelMsg::Runtime {
                agent_id,
                state,
                since,
            } => {
                if agents.peek().transcripts.state(&agent_id).is_some() {
                    agents
                        .write()
                        .transcripts
                        .apply(agent_id, TranscriptFrame::Runtime(state.clone()));
                }
                let heard = Heard { state, since };
                // Most of what a runtime says it said before.
                if runtimes.peek().get(agent_id) != Some(&heard) {
                    runtimes.write().set(agent_id, heard);
                }
            }
            ModelMsg::Live { agent_id, live } => {
                agents
                    .write()
                    .transcripts
                    .apply(agent_id, TranscriptFrame::Live(live));
            }
            ModelMsg::Host {
                machine_seed,
                endpoint,
                agent_counter,
            } => map
                .write()
                .set_host_data(host, machine_seed, endpoint, agent_counter),
            ModelMsg::Auth { auth } => {
                let mut quotas = self.quotas;
                quotas.write().set_auth(host, auth);
            }
            ModelMsg::QuotaUsage { summaries } => {
                let mut quotas = self.quotas;
                quotas.write().set_summaries(host, summaries);
            }
        }
    }

    /// A screen shows `scope`: its agents' transcripts are read from the
    /// copy and followed, live, until no screen shows it.
    pub fn show(&self, scope: Scope) {
        let mut agents = self.agents;
        let mut agents = agents.write();
        *agents.shown.entry(scope).or_default() += 1;
        agents.refresh(&self.map.peek());
    }

    pub fn hide(&self, scope: Scope) {
        let mut agents = self.agents;
        let mut agents = agents.write();
        if let Some(count) = agents.shown.get_mut(&scope) {
            *count -= 1;
            if *count == 0 {
                agents.shown.remove(&scope);
                agents.transcripts.hide(&scope);
            }
        }
        agents.refresh(&self.map.peek());
    }

    /// Lands the transcript of `scope`, once it is read, on the step that
    /// wrote `mail`: the log is read again from the host, so a message the
    /// mail stream brought first is found.
    pub fn land(&self, scope: Scope, endpoint: EndpointId, mail: MessageId) {
        let mut agents = self.agents;
        let mut agents = agents.write();
        agents.landing.insert(
            scope,
            Landing {
                endpoint,
                mail,
                reread: Reread::Due,
            },
        );
        agents.ask_landings(&self.map.peek());
    }

    /// Where the transcript of `scope` is to land; reading it follows it.
    pub fn landing(&self, scope: Scope) -> Option<Landing> {
        self.agents.read().landing.get(&scope).copied()
    }

    /// The transcript of `scope` landed, or cannot.
    pub fn landed(&self, scope: Scope) {
        let mut agents = self.agents;
        agents.write().landing.remove(&scope);
    }

    /// The agent's host's link, while it is attached.
    pub fn host_link(&self, agent: AgentId) -> Option<Link> {
        let host = self.map.peek().host_of_agent(agent)?;
        self.agents.peek().links.get(&host).cloned()
    }

    /// Whether the agent's host is online, read so that the caller hears
    /// when that changes. A host is attached, and its link known, before
    /// it connects: a call made then fails as not connected.
    pub fn online(&self, frame: rho_gui_frame::Frame, agent: AgentId) -> bool {
        let Some(host) = self.map.read().host_of_agent(agent) else {
            return false;
        };
        frame
            .hosts()
            .iter()
            .any(|view| view.id == host && view.status == HostStatus::Online)
    }

    /// The way to call the agent's host, while it is attached.
    pub fn link_of(&self, agent: AgentId) -> Option<AgentsLink> {
        self.host_link(agent).map(AgentsLink::new)
    }
}

impl Agents {
    /// Opens, merges and follows what the shown scopes need now: an agent
    /// that joined a shown workset is read in, and the hosts stream the
    /// live tails of exactly the agents on screen.
    fn refresh(&mut self, map: &AgentMap) {
        let scopes: Vec<Scope> = self.shown.keys().copied().collect();
        let mut open = BTreeSet::new();
        for scope in scopes {
            let Some((lead, agents)) = map.scope_agents(scope) else {
                continue;
            };
            open.extend(agents.iter().copied());
            self.transcripts.show(scope, lead, agents);
        }
        self.client.follow(open.clone());
        for (host, _) in map.hosts() {
            let focused = open
                .iter()
                .copied()
                .filter(|agent| map.host_of_agent(*agent) == Some(host))
                .collect();
            self.client.focus(host, focused);
        }
        self.transcripts
            .forget_live_except(|agent| open.contains(&agent));
        self.ask_landings(map);
    }

    /// Asks the hosts to read again the logs of each shown scope a
    /// landing waits on, after they follow its agents.
    fn ask_landings(&mut self, map: &AgentMap) {
        for (scope, landing) in &mut self.landing {
            if landing.reread != Reread::Due || !self.shown.contains_key(scope) {
                continue;
            }
            landing.reread = Reread::Asked;
            for agent in map
                .scope_agents(*scope)
                .map(|(_, agents)| agents)
                .unwrap_or_default()
            {
                if let Some(host) = map.host_of_agent(agent) {
                    self.client.inspect_mail(host, agent, landing.mail);
                }
            }
        }
    }

    /// What the screen of `scope` draws, once a screen shows it.
    pub fn view(&self, scope: &Scope) -> Option<&UiAgentState> {
        self.transcripts.view(scope)
    }

    /// Whether the agents of `scope` are read to their logs' ends.
    pub fn read_through(&self, scope: &Scope) -> bool {
        self.transcripts.read_through(scope)
    }
}
