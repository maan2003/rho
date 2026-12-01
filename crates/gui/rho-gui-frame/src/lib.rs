//! The rho-gui window, and the contract between it and its screens
//! (`product/window.md`).
//!
//! One screen is in view at a time and fills the window. The frame owns
//! everything around the screens: the places the user has been, most
//! recent first, which `space f` lists and `q` closes back through, and
//! the strip of panes a place has beside it (a thread's terminals and
//! desktops), which `alt-h` and `alt-l` slide along; the
//! `Prompt` that `Places`, `Commands` and every question use; the echo
//! and the top-right status bar; the global keys; the attached hosts; and
//! the user's ledger ([`Frame::attention`]), which every host carries.
//!
//! Everything the user looks at belongs to a [`System`]: chat, desk,
//! notes, agents, raw places. A system owns some kinds of [`Address`],
//! opens a screen component for each, keeps its own streams to every
//! host, offers its commands, and lists its places. The frame names no
//! system; the binary hands it the list ([`Start::systems`]).
//!
//! A screen is a Dioxus component taking [`ScreenProps`]. It tells the
//! frame how it behaves with [`use_screen`]: its keys, its commands, the
//! card a verdict lands on, what the point is on. The frame keeps every
//! open screen mounted, hidden while another is in view, so a screen
//! keeps its scroll and cursor in its own hooks when revisited.
//!
//! Keys: every key reaches the frame's root element (Blitz bubbles a key
//! from the focused element up; it has no capture phase). The frame takes
//! its own first and passes the rest to the screen in view through
//! [`Behaviour::keys`], whose answer says whether the key's default action
//! (a textarea typing it) goes ahead. So a screen attaches no `onkeydown`
//! of its own: one on an inner element would run before the frame's and
//! could swallow `space`, `:` or `escape`. See [`keys`] for which keys
//! are the frame's in `NOR` and `INS`.
//!
//! Mode: each screen has its own [`Here::mode`]. The screen sets `Insert`
//! when it starts typing and focuses what types; `escape` sets `Normal`
//! unless the screen's keys answer it first (a desktop's drawing goes
//! back to live).
//! Whenever the screen in view is in `Normal`, the frame holds the focus
//! on its root, so a screen that ends its own typing (a send) only sets
//! `Normal`. A screen shown again in `Insert` gets the focus back on the
//! element in it that last had it.

mod clock;
mod command;
mod devices;
mod frame;
mod gccp;
mod heading;
mod hosts;
pub mod keys;
mod link;
mod list_window;
mod macros;
mod pairing;
mod place;
mod places;
mod presence;
mod prompt;
mod ranking;
mod screen;
pub mod search;
mod strip;
mod system;
mod theme;
mod view;

pub use clock::use_minute;
pub use command::{Command, Spelling, Target, Via};
pub use frame::{
    CLOSE_AND_DEAL, DEAL_NEXT, DESK, Font, Frame, HostView, NEW_THREAD, SPELLINGS,
    SWITCH_CLAUDE_ACCOUNT, Start, use_frame, use_frame_root,
};
pub use heading::Heading;
pub use keys::{Keyed, Mode, Next, NextKey};
pub use link::open_link;
pub use list_window::{Item, Items, ListWindow, Newest, Windowed, use_list_window};
pub use prompt::{Answer, Line, Prompt, Shape, Takes};
pub use ranking::rank_spellings;
pub use rho_agent_hosts::HostId;
pub use rho_dealer::Address;
pub use rho_places::{TextHit, TextIndex, TextKind, TextSearch, TextTarget};
pub use screen::{
    Behaviour, CardHere, Here, ScreenProps, use_here, use_screen, use_shown_effect, use_shown_memo,
};
pub use system::{
    Finds, Found, FoundText, FoundThread, Label, Make, SearchPoint, System, TextPresenter,
};
pub use theme::Theme;
pub use view::{CSS, FrameView};

/// The hand as last ranked: every card that waits, the one dealt next
/// first. The system that deals publishes it; a screen reads its own
/// card there, such as a thread's `failed` marker.
#[derive(Clone, Copy)]
pub struct Dealt(pub dioxus_native::prelude::Signal<rho_dealer::Hand>);

/// The threads a main-push lease covers, each with when the lease ends
/// (`agents.flow Allow main pushes`). The agents system publishes it;
/// `Places` finds those still covered under `ship-it:`.
#[derive(Clone, Copy)]
pub struct ShipIt(pub dioxus_native::prelude::Memo<Vec<(Address, jiff::Timestamp)>>);

/// What the status bar says of agents on attached hosts that cannot reach
/// their model, a notice for each host and provider: `lab · gpt stuck ·
/// 3`. They post no stop and deal no card for it while it may mend by
/// itself, so the chat system publishes this and the status bar says it
/// quietly, like a host away.
#[derive(Clone, Copy)]
pub struct ModelStuck(pub dioxus_native::prelude::Memo<Vec<String>>);

/// What the deal answers to while it is narrowed, such as `focus tide` or
/// `quiet 45m`; `None` while every card counts. The system that deals
/// publishes it; the status bar shows it while no echo has the room.
#[derive(Clone, Copy)]
pub struct FocusNote(pub dioxus_native::prelude::Signal<Option<String>>);
