//! The agents as this window holds them: the directory, the open logs
//! and what each host says of main pushes, fed by every host's agents
//! session and main-push stream. Nothing here draws.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_agent_hosts::hosts::HostStatus;
use rho_agent_hosts::main_pushes::MainPushStreams;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agent_types::{AgentId, WorksetId};
use rho_agents_client::AgentMap;
use rho_agents_client::log::Logs;
use rho_agents_client::model::{AgentsClient, ModelEvent, ModelMsg};
use rho_agents_client::quota::Quotas;
use rho_agents_client::remote::AgentsLink;
use rho_agents_client::runtimes::{Heard, Runtimes};
use rho_chat::main_pushes::MainPushes;

/// What the agents system keeps beside the directory.
pub struct Agents {
    client: AgentsClient,
    pub logs: Logs,
    links: HashMap<HostId, Link>,
    /// How many screens show each workset's log: a workset shown nowhere
    /// is not followed.
    shown: HashMap<WorksetId, usize>,
}

/// The agents, as every part of this crate holds them. The directory is
/// a signal of its own, which other systems read
/// (`frame.published::<Signal<AgentMap>>()`); so is what the hosts say of
/// main pushes.
#[derive(Clone, Copy)]
pub struct Model {
    pub agents: Signal<Agents>,
    pub map: Signal<AgentMap>,
    pub main_pushes: Signal<MainPushes>,
    /// The streams that hear each host's main pushes.
    main_push_streams: Signal<std::rc::Rc<MainPushStreams>>,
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
    pub fn start() -> Self {
        let (client, mut events) = AgentsClient::spawn();
        let (streams, mut main_push_events) = MainPushStreams::new();
        let model = Self {
            agents: Signal::new(Agents {
                client,
                logs: Logs::default(),
                links: HashMap::new(),
                shown: HashMap::new(),
            }),
            map: Signal::new(AgentMap::default()),
            main_pushes: Signal::new(MainPushes::default()),
            main_push_streams: Signal::new(std::rc::Rc::new(streams)),
            quotas: Signal::new(Quotas::default()),
            runtimes: Signal::new(Runtimes::default()),
        };
        spawn(async move {
            while let Some(ModelEvent { host, msg }) = events.next().await {
                model.heard(host, msg);
            }
        });
        spawn(async move {
            while let Some(event) = main_push_events.next().await {
                let mut main_pushes = model.main_pushes;
                main_pushes.write().heard(event.host, event.heard);
            }
        });
        model
    }

    /// The streams a host carries for the agents: its agents session and
    /// what it says of main pushes.
    pub fn streams(&self, host: HostId, name: &str, link: &Link) -> Vec<Arc<dyn HostStream>> {
        let (mut agents, mut map) = (self.agents, self.map);
        let mut agents = agents.write();
        agents.links.insert(host, link.clone());
        map.write().attach_host(host, name.to_owned());
        agents.client.attach_host(host, name.to_owned());
        vec![
            agents.client.stream(host),
            self.main_push_streams.peek().stream(host),
        ]
    }

    pub fn detached(&self, host: HostId) {
        let (mut agents, mut map, mut main_pushes) = (self.agents, self.map, self.main_pushes);
        let mut agents = agents.write();
        agents.client.detach_host(host);
        agents.links.remove(&host);
        main_pushes.write().forget_host(host);
        let mut quotas = self.quotas;
        quotas.write().forget(host);
        let departed = map.write().detach_host(host);
        for agent in &departed {
            agents.logs.forget(*agent);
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
                    agents.logs.forget(agent);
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
                    agents.logs.forget(*agent);
                }
                map.write().forget_agents(&gone);
                agents.refresh(&map.peek());
                runtimes.write().forget(gone);
            }
            ModelMsg::Listed => map.write().set_listed(host),
            ModelMsg::Rows { agent_id, rows } => agents.write().logs.told(agent_id, &rows),
            ModelMsg::Opened {
                agent_id,
                rows,
                reading,
            } => agents.write().logs.open(agent_id, &rows, reading),
            ModelMsg::Read { agent_id, rows } => {
                if agents.peek().logs.is_open(agent_id) {
                    agents.write().logs.read(agent_id, &rows);
                }
            }
            ModelMsg::Runtime {
                agent_id,
                state,
                since,
            } => {
                let heard = Heard { state, since };
                // Most of what a runtime says it said before.
                if runtimes.peek().get(agent_id) != Some(&heard) {
                    runtimes.write().set(agent_id, heard);
                }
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

    /// A screen shows the workset's log: its agents' logs are read from
    /// the copy and followed, live, until no screen shows it.
    pub fn show(&self, workset: WorksetId) {
        let mut agents = self.agents;
        let mut agents = agents.write();
        *agents.shown.entry(workset).or_default() += 1;
        agents.refresh(&self.map.peek());
    }

    pub fn hide(&self, workset: WorksetId) {
        let mut agents = self.agents;
        let mut agents = agents.write();
        if let Some(count) = agents.shown.get_mut(&workset) {
            *count -= 1;
            if *count == 0 {
                agents.shown.remove(&workset);
            }
        }
        agents.refresh(&self.map.peek());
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
    /// Follows what the shown worksets need now: an agent that joined a
    /// shown workset is read in, and one no screen shows is let go.
    fn refresh(&mut self, map: &AgentMap) {
        let open: BTreeSet<AgentId> = self
            .shown
            .keys()
            .flat_map(|workset| map.workset_agents(*workset))
            .collect();
        self.logs.retain(|agent| open.contains(&agent));
        self.client.follow(open);
    }
}
