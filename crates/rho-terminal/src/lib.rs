//! A host-owned terminal, as a client reaches it.
//!
//! Input is deliberately mode-free on the wire — keystrokes go to the
//! agent host as structured [`protocol::TermKeystroke`]s and are encoded
//! against the terminal's live modes there, so a client never tracks
//! application cursor keys, bracketed paste, or anything else stateful.
//!
//! [`protocol`] is what a client and a host say about terminals; the host
//! and the workset runtime use it alone, without the `client` feature.
//! [`reading`] is a terminal as text to read, as a window shows it in
//! `NOR`.
//! `client` adds what any window needs: dialing a terminal
//! ([`channel`]), hearing which run ([`stream`]), where a viewer looks
//! ([`viewport`]) and the colours a terminal names ([`palette`]).

pub mod protocol;
pub mod reading;

#[cfg(feature = "client")]
pub mod channel;
#[cfg(feature = "client")]
pub mod palette;
#[cfg(feature = "client")]
pub mod stream;
#[cfg(feature = "client")]
pub mod viewport;
