//! The rank's own thread. A rank of thousands of cards takes milliseconds,
//! a frame or more, so none runs on the window's thread: the desk asks
//! ([`Ranking::ask`]) with what it gathered there, the claims as they are
//! and what the user said that moved, and the hand comes back when it is
//! made. The thread keeps the [`Ranker`], which reads again only what
//! moved, and the [`Saids`] it reads the user's words from: read whole
//! from a copy of the ledger's marks as it opened, then following them by
//! what moved.

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use jiff::Zoned;
use rho_dealer::awake::Awake;
use rho_dealer::rank::{Hand, Ranker, SaidsMoved, Sources};
use rho_dealer::{Claim, Saids, Skips, Snapshot};

/// What one rank reads, as the window's thread gathered it.
pub(crate) struct Ask {
    /// Every system's claims, approvals laid over.
    pub(crate) claims: Arc<[Arc<Claim>]>,
    /// What the user said that moved since the last ask.
    pub(crate) saids: SaidsMoved,
    pub(crate) skips: Skips,
    pub(crate) now: Zoned,
}

/// A hand as the rank's thread made it.
pub(crate) struct Made {
    pub(crate) hand: Hand,
    /// What the rank cost its thread.
    pub(crate) took: Duration,
}

/// The way to the rank's thread, which ends when this is dropped.
pub(crate) struct Ranking {
    asks: mpsc::Sender<(Ask, oneshot::Sender<Made>)>,
}

impl Ranking {
    /// Starts the thread, which reads `marks` whole first: each ask then
    /// says what moved since `marks` was copied.
    pub(crate) fn start(marks: Arc<Snapshot>) -> Self {
        let (asks, asked) = mpsc::channel::<(Ask, oneshot::Sender<Made>)>();
        std::thread::Builder::new()
            .name("rho-rank".to_owned())
            .spawn(move || {
                let mut saids = Saids::of(marks.marks());
                drop(marks);
                let (mut ranker, mut awake) = (Ranker::default(), Awake::default());
                for (ask, made) in asked {
                    let at = Instant::now();
                    saids.follow(ask.saids);
                    awake.observe_now();
                    let hand = ranker.rank(
                        &Sources {
                            claims: &ask.claims,
                            saids: &saids,
                            skips: &ask.skips,
                            awake: &awake,
                        },
                        &ask.now,
                    );
                    let _ = made.send(Made {
                        hand,
                        took: at.elapsed(),
                    });
                }
            })
            .expect("the rank's thread starts");
        Self { asks }
    }

    /// The hand `ask` makes. Each ask's `saids` follow the last's, so the
    /// asks are answered in order.
    pub(crate) async fn ask(&self, ask: Ask) -> Made {
        let (made, hand) = oneshot::channel();
        self.asks
            .send((ask, made))
            .expect("the rank's thread runs while the desk does");
        hand.await.expect("the rank's thread answers every ask")
    }
}
