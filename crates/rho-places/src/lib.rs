//! Finding places by name and the words remembered in them, for a
//! window's `Places` and `Commands` (`window.Places`): matching typed words
//! against names, the text index each system keeps of its words, and the
//! ranked listing. The systems say what they hold as [`Found`] places and
//! [`FoundText`] lines; the window draws the [`places::Listing`].

pub mod matching;
pub mod places;
pub mod text_search;

pub use places::PlaceState;
use rho_dealer::Address;
pub use text_search::{TextHit, TextIndex, TextKind, TextQuery, TextSearch, TextTarget};

/// A place `Places` lists, which it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub address: Address,
    pub title: String,
    pub description: String,
    /// A thread and its current status (if any), shown before its project
    /// address.
    pub thread: Option<FoundThread>,
    /// When it last moved, for ordering unvisited places; zero when nothing
    /// says.
    pub recency: u64,
    /// Other words that find it and are not shown, such as `tide@lab` for
    /// a project shown as `tide`.
    pub also: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundThread {
    pub status: Option<String>,
    /// What its agents are doing, as its host last said: `Places` finds
    /// it under `working:` or `stopped:`.
    pub work: Option<rho_agent_types::ThreadWork>,
}

/// An exact location in the owning surface, not a separate place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchPoint {
    Message { message: Address, line: u32 },
    Line(u32),
    Draft(u32),
}

/// The displayed words of a shortlisted text hit and its place.
#[derive(Clone, Debug)]
pub struct FoundText {
    pub address: Address,
    pub title: String,
    pub line: String,
    pub point: SearchPoint,
}
