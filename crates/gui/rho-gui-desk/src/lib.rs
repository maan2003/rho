//! The desk and the deal for rho-gui (`product/desk.md`,
//! `product/deal.md`), and the usage chart (`product/usage.md`), as one
//! system of the frame ([`make`]).
//!
//! The desk is a calm canvas whose mass says how much waits; `space-j`
//! deals the top card from anywhere. What waits is every system's claims
//! ([`rho_gui_frame::System::claims`]) ranked by the dealer against what
//! the user said, which the frame keeps in its ledger. A verdict (`space
//! d`, `m`, `s`) is a fact said there; `space u` takes the last back.

mod chart;
mod claimed;
mod deal;
mod desk;
mod focus;
mod plot;
mod ranker;
mod spell;
mod system;

pub use spell::SPELLINGS;
pub use system::{Ranked, Woke, make};
