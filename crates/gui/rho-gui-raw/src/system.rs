//! The raw places as one system of the frame: it owns an agent's
//! terminals and desktops (`agent:<id>/term/<n>`, `agent:<id>/desktop/<name>`),
//! the rest of an agent's parts being the agents system's, and keeps each
//! host's terminals and desktops streams, published at the root as
//! `Signal<Terminals>` and `Signal<Desktops>`. A terminal or desktop is no
//! place of its own but a pane on the strip of the thread its workset
//! started from (`agents.Work beside an agent`), as long as it runs.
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
use rho_chat::ThreadId;
use rho_chat::mailbox::Mailbox;
use rho_chat::work::Work;
use rho_dealer::Addressed as _;
use rho_desktop_client::stream::{DesktopStreams, Desktops};
use rho_gui_frame::{Address, Frame, Mode, ScreenProps, System};
use rho_terminal::stream::{TerminalStreams, Terminals};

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
    let mut terminals = Signal::new(Terminals::default());
    let (terminal_streams, mut heard) = TerminalStreams::new();
    spawn(async move {
        while let Some(event) = heard.next().await {
            terminals.write().heard(event);
        }
    });
    frame.publish(terminals);
    let browsing = Browsing::new(frame);
    frame.publish(browsing.clone());
    Rc::new(Raw {
        frame,
        desktops,
        streams,
        terminals,
        terminal_streams,
        browsing,
    })
}

struct Raw {
    frame: Frame,
    desktops: Signal<Desktops>,
    streams: DesktopStreams,
    terminals: Signal<Terminals>,
    terminal_streams: TerminalStreams,
    browsing: Browsing,
}

/// The agent and the part when `address` is a raw place: every part of
/// an agent is a terminal or a desktop.
fn place(address: &Address) -> Option<(rho_agent_types::AgentId, Part)> {
    let AgentAddress { agent, part } = AgentAddress::from_address(address)?;
    Some((agent, part))
}

impl Raw {
    fn map(&self) -> Option<Signal<AgentMap>> {
        self.frame.published::<Signal<AgentMap>>()
    }

    /// The terminals, then the desktops, that run in the worksets started
    /// from `thread`, each by the agent the host says runs it, in a steady
    /// order: by agent, then number or name.
    fn attached_to(&self, thread: ThreadId) -> Vec<Address> {
        let (Some(map), Some(mail)) = (self.map(), self.frame.published::<Signal<Mailbox>>())
        else {
            return Vec::new();
        };
        let (map, mail) = (map.read(), mail.read());
        let work = Work {
            agents: &map,
            mail: &*mail,
        };
        let on_thread = |encoded: &str| {
            let owner = rho_agent_types::AgentId::from_encoded(encoded).ok()?;
            (work.workset_thread(owner)? == thread).then_some(owner)
        };
        let mut terminals: Vec<_> = self
            .terminals
            .read()
            .all()
            .filter_map(|(_, info)| Some((on_thread(&info.agent)?, info.terminal_id)))
            .collect();
        terminals.sort_by_key(|(owner, terminal)| (owner.encoded(), *terminal));
        let mut desktops: Vec<_> = self
            .desktops
            .read()
            .all()
            .filter_map(|(_, session)| Some((on_thread(&session.agent)?, session.name.clone())))
            .collect();
        desktops.sort_by(|a, b| (a.0.encoded(), &a.1).cmp(&(b.0.encoded(), &b.1)));
        terminals
            .into_iter()
            .map(|(owner, terminal)| AgentAddress::terminal(owner, terminal))
            .chain(
                desktops
                    .into_iter()
                    .filter_map(|(owner, name)| AgentAddress::desktop(owner, name)),
            )
            .map(|pane| pane.address())
            .collect()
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
        vec![
            self.streams.stream(host),
            self.terminal_streams.stream(host),
        ]
    }

    fn detached(&self, host: HostId) {
        let (mut desktops, mut terminals) = (self.desktops, self.terminals);
        desktops.write().forget(host);
        terminals.write().forget(host);
    }

    fn attached(&self, place: &Address) -> Vec<Address> {
        match ThreadId::from_address(place) {
            Some(thread) => self.attached_to(thread),
            None => Vec::new(),
        }
    }

    fn is_pane(&self, address: &Address) -> bool {
        place(address).is_some()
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
