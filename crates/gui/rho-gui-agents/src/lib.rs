//! The agents' work in rho-gui (`product/agents.md`): a workset's
//! transcript, the tools it runs, and the pushes and fetches that wait
//! for the user at the top of their thread. One [`System`] of
//! the frame; [`make`] is what the binary lists.
//!
//! The model is [`rho_agents_client`]'s, fed by every host's agents
//! session (`model`). The directory is published at the root as
//! `Signal<AgentMap>`, and what waits for the user as
//! `Signal<rho_chat::git::GitAsks>`, and each host's account and quota
//! as `Signal<rho_agents_client::quota::Quotas>`, for the systems that
//! read them. The
//! mail is the chat system's: this one reads the `Signal<Mailbox>` it
//! publishes, for what the work is called and what its mail said.

mod accounts;
mod asks;
mod captions;
mod lines;
mod model;
mod naming;
mod steer;
mod tools;
mod transcript;
mod visualization;

use std::rc::Rc;
use std::sync::Arc;

use dioxus_native::prelude::*;
pub use model::Model;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agent_types::UnixMs;
use rho_agents_client::address::{AgentAddress, Scope, ScopeAddress as _, WorksetAddress};
use rho_chat::mailbox::Mailbox;
use rho_dealer::Addressed as _;
use rho_gui_frame::{Address, Command, Frame, ScreenProps, System};

/// Every command this system spells, for ranking against the others'.
pub static SPELLINGS: &[&rho_gui_frame::Spelling] = &[
    &asks::APPROVE_PUSH,
    &asks::DENY_PUSH,
    &steer::REWIND_AGENT,
    &steer::REWIND_AGENT_TO_HERE,
    &steer::COMPACT_AGENT,
    &steer::RESET_AGENT_CACHE,
    &steer::SET_AGENT_RUNTIME,
    &steer::STOP_AGENT,
    &steer::CANCEL_AGENT_REQUEST,
    &steer::OPEN_THREAD,
    &steer::OPEN_TRANSCRIPT,
    &steer::FILTER_TRANSCRIPT,
    &tools::OPEN_TERMINAL,
    &tools::NEW_TERMINAL,
    &tools::OPEN_DESKTOP,
];

/// The address kinds this system opens: an agent's transcript (its
/// terminals and desktops are rho-gui-raw's), and a workset's transcript.
const KINDS: &[&str] = &[AgentAddress::KIND, WorksetAddress::KIND];

/// The agents system, made once at the window's root.
pub fn make(frame: Frame) -> Rc<dyn System> {
    let model = Model::start(frame);
    frame.publish(model);
    frame.publish(model.map);
    frame.publish(model.asks);
    frame.publish(model.quotas);
    Rc::new(Agents { frame, model })
}

struct Agents {
    frame: Frame,
    model: Model,
}

impl System for Agents {
    fn kinds(&self) -> &'static [&'static str] {
        KINDS
    }

    fn owns(&self, address: &Address) -> bool {
        Scope::from_address(address).is_some()
    }

    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>> {
        Scope::from_address(address)?;
        Some(transcript::TranscriptScreen)
    }

    fn css(&self) -> &'static str {
        CSS
    }

    fn title(&self, address: &Address) -> Option<String> {
        let map = self.model.map.peek();
        let mail = mailbox(self.frame);
        let mail = mail.as_ref().map(|mail| mail.peek());
        let names = naming::Names {
            map: &map,
            mail: mail.as_deref(),
        };
        let scope = Scope::from_address(address)?;
        let (lead, _) = map.scope_agents(scope)?;
        Some(match scope {
            Scope::Workset(_) => names.work_name(lead).work(),
            Scope::Agent(agent) => names.work_name(agent).agent(),
        })
    }

    fn agent_name(&self, agent: rho_agent_types::AgentId) -> Option<String> {
        self.title(&Scope::Agent(agent).address())
    }

    fn streams(
        &self,
        host: HostId,
        name: &str,
        _endpoint: Option<rho_agent_types::EndpointId>,
        link: &Link,
    ) -> Vec<Arc<dyn HostStream>> {
        self.model.streams(host, name, link)
    }

    fn detached(&self, host: HostId) {
        self.model.detached(host);
    }

    fn commands(&self, frame: Frame) -> Vec<Command> {
        let mut commands = tools::commands(frame, self.model);
        commands.push(accounts::command(frame, self.model));
        commands.extend(steer::commands(frame, self.model));
        commands.extend(asks::commands(frame, self.model));
        commands
    }

    fn inset(&self, address: &Address) -> Option<Component<ScreenProps>> {
        (address.kind() == rho_chat::ThreadId::KIND)
            .then_some(asks::Waiting as Component<ScreenProps>)
    }

    fn claims(&self, _: &rho_dealer::Marks) -> Vec<Arc<rho_dealer::Claim>> {
        asks::claims(self.frame, self.model)
            .into_iter()
            .map(Arc::new)
            .collect()
    }

    fn host(&self, address: &Address) -> Option<HostId> {
        let map = self.model.map.peek();
        let (agent, _) = map.scope_agents(Scope::from_address(address)?)?;
        map.host_of_agent(agent)
    }
}

/// The mail, once the chat system has published it.
pub(crate) fn mailbox(frame: Frame) -> Option<Signal<Mailbox>> {
    frame.published::<Signal<Mailbox>>()
}

/// When something was said, in the user's time zone: the time today, the
/// day and time otherwise.
pub(crate) fn clock(at: UnixMs) -> String {
    let Ok(at) = jiff::Timestamp::from_millisecond(at.0 as i64) else {
        return String::new();
    };
    let zone = zone();
    let at = at.to_zoned(zone.clone());
    let today = jiff::Timestamp::now().to_zoned(zone).date();
    if at.date() == today {
        at.strftime("%H:%M").to_string()
    } else {
        at.strftime("%b %-d %H:%M").to_string()
    }
}

/// How long the user's time zone is taken as read: asking the system
/// costs a microsecond, and a transcript asks once a step. A zone the user
/// changes shows within it.
const ZONE_READ_FOR: std::time::Duration = std::time::Duration::from_secs(60);

/// The user's time zone, read from the system at most once a minute.
fn zone() -> jiff::tz::TimeZone {
    thread_local! {
        static ZONE: std::cell::RefCell<Option<(std::time::Instant, jiff::tz::TimeZone)>> =
            const { std::cell::RefCell::new(None) };
    }
    ZONE.with_borrow_mut(|zone| match zone {
        Some((read, zone)) if read.elapsed() < ZONE_READ_FOR => zone.clone(),
        _ => {
            let read = jiff::tz::TimeZone::system();
            *zone = Some((std::time::Instant::now(), read.clone()));
            read
        }
    })
}

/// The screens' look, on the frame's design tokens.
pub(crate) const CSS: &str = include_str!("agents.css");

#[cfg(test)]
mod tests {
    use rho_chat::AgentRef;
    use rho_dealer::Addressed as _;

    use super::AgentAddress;

    /// An agent's plain address is the one a thread names its
    /// participants by, so a participant opens on its transcript.
    #[test]
    fn the_plain_form_is_the_participants_one() {
        let agent =
            rho_agent_types::AgentId::from_counter(7, &rho_agent_types::AgentIdDomain(7)).unwrap();
        assert_eq!(
            AgentAddress::transcript(agent).address(),
            AgentRef(agent).address()
        );
    }
}
