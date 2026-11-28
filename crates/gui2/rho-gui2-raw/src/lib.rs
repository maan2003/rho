//! The raw places of rho-gui2 (`window.raw places share one dual-escape
//! model`): screens that hand the keyboard to a guest. A workset's
//! terminal ([`TerminalScreen`]) and its desktops ([`DesktopScreen`]).
//!
//! Each paints its guest in a Blitz custom widget below the 32 px top row
//! and takes, in `INS`, every key the frame passes it; `escape` is the
//! frame's and drops the place into `NOR`, and the physical `escape`
//! reaches the guest as its own.

pub mod desktop;
mod place;
mod terminal;
mod theme;

pub use desktop::{DesktopPlace, DesktopScreen};
pub use place::LinkHandle;
pub use terminal::{TerminalPlace, TerminalScreen};
