//! A host-owned shell, as a client reaches it.
//!
//! [`protocol`] is what a client and a host say about shells; the host and
//! the workset runtime use it alone, without features. With `client`,
//! [`channel`] dials a shell and [`state`] folds what its host says.

pub mod protocol;

#[cfg(feature = "client")]
pub mod channel;
#[cfg(feature = "client")]
pub mod state;
