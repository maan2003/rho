//! What plugs into the frame.

use std::rc::Rc;
use std::sync::Arc;

use dioxus_native::prelude::Component;
use rho_agent_hosts::{HostId, HostStream, Link};
use rho_agent_types::{AgentId, EndpointId};
pub use rho_places::places::Finds;
pub use rho_places::{Found, FoundText, FoundThread, SearchPoint};
use rho_places::{TextHit, TextSearch};

use crate::{Address, Command, Frame, Mode, ScreenProps};

/// Says what a remembered line a search found is, when it is the
/// system's: the place it is in and its words ([`System::text_presenter`]).
pub type TextPresenter<'a> = Box<dyn FnMut(&TextHit) -> Option<FoundText> + 'a>;

/// A label as the window calls it, which the threads tagged with it
/// carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    /// The label's own address, the row `Places` lists it by.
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
    /// what the user calls the host, and `endpoint` the identity its log
    /// goes by, when it is known before the host first answers: so an
    /// away host's places are still its own.
    fn streams(
        &self,
        _host: HostId,
        _name: &str,
        _endpoint: Option<EndpointId>,
        _link: &Link,
    ) -> Vec<Arc<dyn HostStream>> {
        Vec::new()
    }

    fn detached(&self, _host: HostId) {}

    /// Opening `address` does something other than show a screen, such as
    /// a bookmark opening its page: the system does it and says `true`,
    /// and `address` never enters the places the user has been. A card
    /// visited so is the card in view until the places move
    /// ([`Frame::visited`]): a pull passes over it.
    fn visit(&self, _address: &Address) -> bool {
        false
    }

    /// Its commands, given the place in view (`frame.here()`, a thread
    /// while a pane on its strip is in view), which list whether or not
    /// the screen is its own (`window.commands are global`).
    fn commands(&self, _frame: Frame) -> Vec<Command> {
        Vec::new()
    }

    /// Every place of its own that `Places` lists by name: threads,
    /// labels, pages, bookmarks, notes and charts, never a command. The
    /// frame joins them with the cards that wait and the places the user
    /// visited, and keeps them from one `Places` to the next. A system that
    /// keeps its rows too may hand on only those that moved since it was
    /// last asked ([`Finds::Moved`]), and a long listing a piece at a time
    /// ([`Finds::Part`]), when it tells the frame (`Frame::places_moved`):
    /// the frame's listing is its one caller.
    fn find(&self) -> Finds {
        Finds::Every(Vec::new())
    }

    /// Hands `search` a snapshot of each text index it keeps, for the
    /// kinds the search includes: `Places` searches the words in messages
    /// and notes on a thread of its own, and every draft half written.
    fn text_sources(&self, _search: &mut TextSearch) {}

    /// Says what each hit the search found in its sources is.
    fn text_presenter(&self) -> Option<TextPresenter<'_>> {
        None
    }

    /// What of its own wants the user, given the user's marks: the desk
    /// ranks every system's claims and deals them. The desk keeps them
    /// until a signal read here moves, so read what they follow (not
    /// `peek`), and leave the time to the ranking: a claim says since
    /// when, not how much it weighs now. A claim that did not change is
    /// best handed out as the same `Arc` again. `None` while the system
    /// is still reading what it claims from, such as the mail copy at a
    /// start: the desk says it is reading rather than that nothing waits.
    fn claims(&self, _marks: &rho_dealer::Marks) -> Option<Vec<Arc<rho_dealer::Claim>>> {
        Some(Vec::new())
    }

    /// The words the user has half written at `address`, such as a
    /// thread's draft, kept until sent; `None` where there are none.
    fn draft(&self, _address: &Address) -> Option<String> {
        None
    }

    /// What the window calls an agent, such as `eng-b8os`, where a host
    /// names it by its id; `None` from a system that does not hold it.
    fn agent_name(&self, _agent: AgentId) -> Option<String> {
        None
    }

    /// The labels `address` carries; a label carries itself.
    fn labels(&self, _address: &Address) -> Vec<Label> {
        Vec::new()
    }

    /// The panes on `place`'s strip, left to right after its own column:
    /// the live terminals and desktops attached to a thread (`chat.Thread`,
    /// `agents.Work beside an agent`). Read what they follow (not `peek`):
    /// the strip's edge mark is drawn again as they come and go.
    fn attached(&self, _place: &Address) -> Vec<Address> {
        Vec::new()
    }

    /// Whether `address`, one of its own, is only ever a pane on a place's
    /// strip ([`Self::attached`]) and never a place of its own: `Places`
    /// never lists it and the places a window keeps never hold it.
    fn is_pane(&self, _address: &Address) -> bool {
        false
    }

    /// The host `address` lives on, when it lives on one.
    fn host(&self, _address: &Address) -> Option<HostId> {
        None
    }

    /// The hosts whose words the screen at `address` shows: the one it
    /// lives on ([`Self::host`]), or more, as the usage chart shows every
    /// host's. While it is in view, one of them away is red on the status
    /// line.
    fn reads(&self, address: &Address) -> Vec<HostId> {
        self.host(address).into_iter().collect()
    }

    /// The font family `address` is set in when it is not the window's, as
    /// CSS names it, such as a terminal's monospace while it is read in
    /// `mode`: while it is in view the whole window is, its heading, the
    /// status bar and the prompt too, as rho-gui's were.
    fn face(&self, _address: &Address, _mode: Mode) -> Option<&'static str> {
        None
    }
}
