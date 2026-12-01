//! How rho spends the user's attention.
//!
//! Everything in the user's world has an [`Address`]: a chat thread, a note.
//! Most are never stored; a source says they exist and what they have done.
//! What the user did about them, what they named them, and the notes they
//! wrote, is kept in the ledger as facts ([`facts`]). [`marks`] reads them into
//! what each address comes to.
//!
//! [`mod@rank`] reads what the sources claim and the user's facts as they were
//! said, and deals the hand; nothing about ranking is stored. The curves
//! are tuned by hand, so their constants all sit in [`curve`].

pub mod address;
pub mod away;
pub mod curve;
pub mod desk;
pub mod facts;
pub mod focus;
pub mod marks;
pub mod rank;
pub mod signal;
pub mod until;
pub mod when;

pub use address::{Address, Addressed};
pub use away::Away;
pub use marks::{Marks, MarksRevision, Moved, Snapshot};
pub use rank::{Card, Claim, Hand, Saids, rank};
pub use until::Until;
