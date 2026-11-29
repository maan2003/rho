//! The raw places of rho-gui (`window.raw places share one dual-escape
//! model`): screens that hand the keyboard to a guest. A workset's
//! terminal ([`TerminalScreen`]), its desktops ([`DesktopScreen`]), and
//! browser pages ([`PageScreen`]).
//!
//! Each paints its guest in a Blitz custom widget below the 34 px top row
//! and takes, in `INS`, every key the frame passes it; `escape` is the
//! frame's and drops the place into `NOR`, and the physical `escape`
//! reaches the guest as its own.

pub mod desktop;
mod keys;
mod page;
mod place;
mod system;
mod terminal;
mod theme;

pub use desktop::{DesktopPlace, DesktopScreen, Feed};
pub use page::PageScreen;
pub use place::LinkHandle;
pub use system::make;

/// Every command the raw system spells, for a test that ranks all systems'
/// together.
pub static SPELLINGS: &[&rho_gui_frame::Spelling] = &[
    &desktop::DRAW_ON_DESKTOP,
    &desktop::BACK_TO_LIVE,
    &page::OPEN_PAGE,
    &page::BOOKMARK_PAGE,
    &page::REMOVE_BOOKMARK,
];

/// The raw places' look, on the frame's design tokens.
pub const CSS: &str = include_str!("raw.css");
pub use terminal::grid::{FAMILY as TERMINAL_FACE, FONTS as TERMINAL_FONTS};
pub use terminal::{TerminalPlace, TerminalScreen};
