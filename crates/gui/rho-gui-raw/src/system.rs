//! The raw places as one system of the frame: it owns an agent's
//! terminals and desktops (`agent:<id>/term/<n>`, `agent:<id>/desktop/<name>`),
//! the rest of an agent's parts being the agents system's, and keeps each
//! host's desktops stream, published at the root as `Signal<Desktops>`.
//! It owns the browser's pages and bookmarks too (`page:<id>`,
//! `bookmark:<id>`), with the browser published as [`Browsing`].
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
use rho_browser::PageId;
use rho_browser::bookmarks::BookmarkId;
use rho_chat::mailbox::Mailbox;
use rho_dealer::Addressed as _;
use rho_desktop_client::stream::{DesktopStreams, Desktops};
use rho_gui_frame::{Address, Frame, Mode, ScreenProps, System};

use crate::page::{Browsing, PageScreen, heading};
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
    let browsing = Browsing::new(frame);
    frame.publish(browsing.clone());
    Rc::new(Raw {
        frame,
        desktops,
        streams,
        browsing,
    })
}

struct Raw {
    frame: Frame,
    desktops: Signal<Desktops>,
    streams: DesktopStreams,
    browsing: Browsing,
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
        &[AgentAddress::KIND, PageId::KIND, BookmarkId::KIND]
    }

    fn owns(&self, address: &Address) -> bool {
        match address.kind() {
            PageId::KIND | BookmarkId::KIND => true,
            _ => place(address).is_some(),
        }
    }

    /// A desktop the agent's host has said it does not run is gone; until
    /// the host has said, it opens and waits.
    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        if PageId::from_address(address).is_some() {
            return Some(PageScreen);
        }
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

    /// A terminal read in `NOR` is set in its grid's face; typed into, the
    /// grid alone is, and the window keeps its own.
    fn face(&self, address: &Address, mode: Mode) -> Option<&'static str> {
        match (place(address)?, mode) {
            ((_, Part::Terminal(_)), Mode::Normal) => Some(crate::terminal::grid::FAMILY),
            _ => None,
        }
    }

    /// The work and the tool, `tide · Flaky clock test · term 1`; by the
    /// agent's code until the mail is in.
    fn title(&self, address: &Address) -> Option<String> {
        if let Some(page) = PageId::from_address(address) {
            return Some(heading(page));
        }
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

    fn streams(
        &self,
        host: HostId,
        _name: &str,
        _endpoint: Option<rho_agent_types::EndpointId>,
        _link: &Link,
    ) -> Vec<Arc<dyn HostStream>> {
        vec![self.streams.stream(host)]
    }

    fn detached(&self, host: HostId) {
        let mut desktops = self.desktops;
        desktops.write().forget(host);
    }

    /// A bookmark opens its page and is no place of its own.
    fn visit(&self, address: &Address) -> bool {
        let Some(bookmark) = BookmarkId::from_address(address) else {
            return false;
        };
        self.browsing.visit(bookmark);
        true
    }

    fn commands(&self, frame: Frame) -> Vec<rho_gui_frame::Command> {
        self.browsing.commands(frame)
    }

    fn find(&self) -> rho_gui_frame::Finds {
        rho_gui_frame::Finds::Every(
            self.browsing
                .find()
                .into_iter()
                .map(std::rc::Rc::new)
                .collect(),
        )
    }

    /// Read, not peeked: a place restored before its agent is known dials
    /// once the map knows it.
    fn host(&self, address: &Address) -> Option<HostId> {
        let (agent, _) = place(address)?;
        self.map()?.read().host_of_agent(agent)
    }
}
