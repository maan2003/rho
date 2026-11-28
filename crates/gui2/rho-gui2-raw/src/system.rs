//! The raw places as one system of the frame: it owns an agent's
//! terminals and desktops (`agent:<id>/term/<n>`, `agent:<id>/desktop/<name>`),
//! the rest of an agent's parts being the agents system's, and keeps each
//! host's desktops stream, published at the root as `Signal<Desktops>`.
//!
//! The commands that open a terminal or a desktop are the agents
//! system's, which knows which workset is meant here.

use std::rc::Rc;
use std::sync::Arc;

use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agents_client::AgentMap;
use rho_agents_client::address::{AgentAddress, Part};
use rho_dealer::Addressed as _;
use rho_chat::mailbox::Mailbox;
use rho_desktop_client::stream::{DesktopStreams, Desktops};
use rho_gui2_frame::{Address, Frame, ScreenProps, System};

use crate::{DesktopScreen, TerminalScreen};

/// The raw places' system, made once at the window's root.
pub fn make(frame: Frame) -> Rc<dyn System> {
    let mut desktops = Signal::new(Desktops::default());
    let (streams, mut events) = DesktopStreams::new();
    spawn(async move {
        while let Some(event) = events.next().await {
            desktops.write().heard(event);
        }
    });
    frame.publish(desktops);
    Rc::new(Raw {
        frame,
        desktops,
        streams,
    })
}

struct Raw {
    frame: Frame,
    desktops: Signal<Desktops>,
    streams: DesktopStreams,
}

/// The agent and the part when `address` is a raw place.
fn place(address: &Address) -> Option<(rho_agent_types::AgentId, Part)> {
    let AgentAddress { agent, part } = AgentAddress::from_address(address)?;
    matches!(part, Part::Terminal(_) | Part::Desktop(_)).then_some((agent, part))
}

impl Raw {
    fn map(&self) -> Option<Signal<AgentMap>> {
        self.frame.published::<Signal<AgentMap>>()
    }
}

impl System for Raw {
    fn kinds(&self) -> &'static [&'static str] {
        &[AgentAddress::KIND]
    }

    fn owns(&self, address: &Address) -> bool {
        place(address).is_some()
    }

    /// A desktop the agent's host has said it does not run is gone; until
    /// the host has said, it opens and waits.
    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        let (agent, part) = place(address)?;
        Some(match part {
            Part::Terminal(_) => TerminalScreen,
            Part::Desktop(name) => {
                let host = self.host(address);
                let desktops = self.desktops.peek();
                let listed = host.and_then(|host| desktops.of_host(host));
                if let Some(sessions) = listed
                    && !sessions
                        .iter()
                        .any(|session| session.agent == agent.encoded() && session.name == name)
                {
                    return None;
                }
                DesktopScreen
            }
            _ => return None,
        })
    }

    fn css(&self) -> &'static str {
        crate::CSS
    }

    /// The work and the tool, `tide · Flaky clock test · term 1`; by the
    /// agent's code until the mail is in.
    fn title(&self, address: &Address) -> Option<String> {
        let (agent, part) = place(address)?;
        let map = self.map()?;
        let map = map.peek();
        let work = match self.frame.published::<Signal<Mailbox>>() {
            Some(mail) => rho_chat::work::Work {
                agents: &map,
                mail: &*mail.peek(),
            }
            .name(agent)
            .work(),
            None => map.agent_code(agent),
        };
        Some(rho_agents_client::work_name::tool_title(&work, &part))
    }

    fn streams(&self, host: HostId, _name: &str, _link: &Link) -> Vec<Arc<dyn HostStream>> {
        vec![self.streams.stream(host)]
    }

    fn detached(&self, host: HostId) {
        let mut desktops = self.desktops;
        desktops.write().forget(host);
    }

    fn host(&self, address: &Address) -> Option<HostId> {
        let (agent, _) = place(address)?;
        self.map()?.peek().host_of_agent(agent)
    }
}
