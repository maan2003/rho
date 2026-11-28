//! Comint-style editor surface for a host-owned shell.
//!
//! The multibuffer keeps a read-only projection of host-owned structured
//! shell state beside the writable pending command. State deltas update the
//! projection without disturbing a draft while commands run.
//!
//! [`protocol`] is what a client and a host say about shells; the host and
//! the workset runtime use it alone, without features. With `client`,
//! [`channel`] dials a shell and [`state`] folds what its host says. With
//! `ui`, [`ui`] is the shells as the frame shows them: the surface and its
//! keys.

pub mod protocol;

#[cfg(feature = "client")]
pub mod channel;
#[cfg(feature = "client")]
pub mod state;
#[cfg(feature = "ui")]
mod surface;
#[cfg(feature = "ui")]
pub mod ui;

#[cfg(feature = "ui")]
pub use surface::*;
