//! What plugs into the frame.

use std::rc::Rc;
use std::sync::Arc;

use dioxus_native::prelude::Component;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agent_types::AgentId;

use crate::{Address, Command, Frame, ScreenProps};

/// A place `Places` lists by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub address: Address,
    pub title: String,
    /// The card words when it waits, the latest words otherwise.
    pub description: String,
    /// When it last moved, for ordering unvisited places; zero when
    /// nothing says.
    pub recency: u64,
    /// Words that find it and are not shown, such as `tide@lab`.
    pub also: Vec<String>,
}

/// A project as the window calls it, which the places in it belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    /// The project's own address.
    pub address: Address,
    /// What the user calls it, such as `tide`, or `tide@lab` when two
    /// hosts have a `tide`.
    pub name: String,
}

/// Makes a system, once, at the window's root, where its signals live as
/// long as the window and it may `spawn` the pumps for its own streams.
pub type Make = fn(Frame) -> Rc<dyn System>;

/// A system owns a few kinds of address and everything about them. It
/// keeps its state in signals of its own, so every method takes `&self`.
pub trait System: 'static {
    /// The address kinds it opens, a fast filter before [`Self::owns`].
    fn kinds(&self) -> &'static [&'static str];

    /// Whether `address`, of one of its kinds, is its own. Exactly one
    /// system owns each address; where two systems share a kind (the
    /// `agent:` terminal and desktop parts belong to raw places, the rest
    /// to agents) each answers for its own parts. The owner of a place
    /// owns its commands too.
    fn owns(&self, _address: &Address) -> bool {
        true
    }

    /// The component that shows `address`; `None` when no such place is
    /// (any more). A place whose host has not said yet still opens, and
    /// the screen shows what it has cached or that it waits.
    fn screen(&self, address: &Address) -> Option<Component<ScreenProps>>;

    /// The rules its screens are drawn with, put in the document once.
    /// Use the frame's tokens (`var(--quiet)`), not values of their own.
    fn css(&self) -> &'static str {
        ""
    }

    /// What `address` is called, for `Places` and the echo line.
    fn title(&self, _address: &Address) -> Option<String> {
        None
    }

    /// The streams it keeps to a host, opened on every connect. `name` is
    /// what the user calls the host.
    fn streams(&self, _host: HostId, _name: &str, _link: &Link) -> Vec<Arc<dyn HostStream>> {
        Vec::new()
    }

    fn detached(&self, _host: HostId) {}

    /// Opening `address` does something other than show a screen, such as
    /// a bookmark opening its page: the system does it and says `true`,
    /// and `address` never enters the places the user has been.
    fn visit(&self, _address: &Address) -> bool {
        false
    }

    /// Its commands, given the screen in view (`frame.here()`), which
    /// list whether or not the screen is its own (`window.commands are
    /// global`).
    fn commands(&self, _frame: Frame) -> Vec<Command> {
        Vec::new()
    }

    /// Its places for `Places`.
    fn find(&self) -> Vec<Found> {
        Vec::new()
    }

    /// What it shows inside another system's screen, such as a push
    /// waiting for approval below a thread's draft. The screen that hosts
    /// insets renders [`Frame::insets`] for its address.
    fn inset(&self, _address: &Address) -> Option<Component<ScreenProps>> {
        None
    }

    /// What of its own wants the user now, given the user's marks: the
    /// desk ranks every system's claims and deals them.
    fn claims(&self, _marks: &rho_dealer::Marks, _now: jiff::Timestamp) -> Vec<rho_dealer::Claim> {
        Vec::new()
    }

    /// The screen that shows `address` as one of its lines, when it has
    /// one: a message, the thread it is read in. A place about such a line
    /// (a private reply) opens there.
    fn shown_in(&self, _address: &Address) -> Option<Address> {
        None
    }

    /// What the window calls an agent, such as `eng-b8os`, where a host
    /// names it by its id; `None` from a system that does not hold it.
    fn agent_name(&self, _agent: AgentId) -> Option<String> {
        None
    }

    /// The project `address` is in, when it is in one; a project is in
    /// itself.
    fn project(&self, _address: &Address) -> Option<Project> {
        None
    }

    /// The host `address` lives on, when it lives on one.
    fn host(&self, _address: &Address) -> Option<HostId> {
        None
    }
}
