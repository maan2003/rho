//! What every system claims, each kept until something it read moves. A
//! host's chat is long and its claims read every thread, so a rank asks
//! again only the systems whose reads moved. The time passing asks
//! nothing again: a claim says since when, and the ranking weighs it.

use std::panic::Location;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use dioxus_native::prelude::dioxus_vdom::{ReactiveContext, ScopeId, current_scope_id};
use dioxus_native::prelude::*;
use futures::channel::mpsc::UnboundedSender;
use rho_dealer::Claim;
use rho_gui_frame::{Frame, System};

/// Every system's claims as they last said them.
pub(crate) struct Claimed {
    /// Where the watches live: the scope the desk was made in.
    scope: ScopeId,
    /// Wakes the rank when what a system read moves.
    woke: UnboundedSender<()>,
    /// One per system, once the first rank asks: the systems are still
    /// being made when the desk is.
    held: Vec<Held>,
}

/// One system's claims and what they read.
struct Held {
    system: Rc<dyn System>,
    watch: ReactiveContext,
    /// Set when anything the claims read moves; they are asked again.
    moved: Arc<AtomicBool>,
    claims: Vec<Rc<Claim>>,
}

impl Claimed {
    /// Made in the desk's scope; `woke` hears every move.
    pub(crate) fn new(woke: UnboundedSender<()>) -> Self {
        Self {
            scope: current_scope_id(),
            woke,
            held: Vec::new(),
        }
    }

    /// Every system's claims now, asking again only those whose reads
    /// moved since they last said them. The marks are read in each
    /// system's watch: every claim follows them.
    pub(crate) fn claims(&mut self, frame: Frame) -> Vec<Rc<Claim>> {
        if self.held.is_empty() {
            self.held = frame
                .systems()
                .into_iter()
                .map(|system| self.watch(system))
                .collect();
        }
        let attention = frame.attention();
        for held in &mut self.held {
            if !held.moved.swap(false, Ordering::Relaxed) {
                continue;
            }
            let started = Instant::now();
            held.claims = held
                .watch
                .reset_and_run_in(|| held.system.claims(&attention.read().marks));
            tracing::debug!(
                system = ?held.system.kinds(),
                claims = held.claims.len(),
                took = ?started.elapsed(),
                "claimed"
            );
        }
        self.held
            .iter()
            .flat_map(|held| held.claims.iter().cloned())
            .collect()
    }

    /// Each system whose reads moved since it last said its claims, by
    /// its kinds. None before the first rank, which asks them all.
    pub(crate) fn moved(&self) -> Vec<&'static [&'static str]> {
        self.held
            .iter()
            .filter(|held| held.moved.load(Ordering::Relaxed))
            .map(|held| held.system.kinds())
            .collect()
    }

    /// `system`'s watch, which has it asked at the first rank.
    fn watch(&self, system: Rc<dyn System>) -> Held {
        let moved = Arc::new(AtomicBool::new(true));
        let callback = {
            let moved = moved.clone();
            let woke = self.woke.clone();
            move || {
                moved.store(true, Ordering::Relaxed);
                let _ = woke.unbounded_send(());
            }
        };
        Held {
            system,
            watch: ReactiveContext::new_with_callback(callback, self.scope, Location::caller()),
            moved,
            claims: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use dioxus_native::prelude::*;
    use rho_dealer::curve::Curve;
    use rho_dealer::rank::CardKind;
    use rho_dealer::{Address, Claim};
    use rho_gui_frame::{Font, Frame, Line, ScreenProps, Start, System, Theme, use_frame_root};

    use super::Claimed;

    thread_local! {
        /// How often each stand-in system was asked for its claims.
        static ASKED: [Cell<u32>; 2] = const { [Cell::new(0), Cell::new(0)] };
    }

    fn asked() -> [u32; 2] {
        ASKED.with(|asked| [asked[0].get(), asked[1].get()])
    }

    /// Claims one card per what its signal counts; system 1 reads nothing
    /// but the marks.
    struct Counting {
        index: usize,
        count: Option<Signal<u32>>,
    }

    impl System for Counting {
        fn kinds(&self) -> &'static [&'static str] {
            &[]
        }

        fn screen(&self, _address: &Address) -> Option<Component<ScreenProps>> {
            None
        }

        fn claims(&self, _marks: &rho_dealer::Marks) -> Vec<Rc<Claim>> {
            ASKED.with(|asked| asked[self.index].set(asked[self.index].get() + 1));
            let count = self.count.map_or(1, |count| *count.read());
            (0..count)
                .map(|n| {
                    Rc::new(Claim::new(
                        Address::new("stand-in", format!("{}-{n}", self.index)),
                        Curve::Waiting {
                            head_start: 1.0,
                            since: jiff::Timestamp::UNIX_EPOCH,
                        },
                        CardKind::Waits,
                        "",
                    ))
                })
                .collect()
        }
    }

    /// The count system 0 claims by.
    #[derive(Clone, Copy)]
    struct Count(Signal<u32>);

    struct NoLine;

    impl Line for NoLine {
        fn text(&self) -> String {
            String::new()
        }

        fn start(&self, _text: &str) {}

        fn key(&self, _key: &KeyboardData) -> bool {
            false
        }

        fn view(&self) -> Element {
            rsx! {}
        }
    }

    fn window() -> Element {
        use_frame_root(NoLine, || Start {
            db: rho_db::RhoDb::in_memory(),
            runtime: tokio::runtime::Handle::current(),
            systems: vec![
                |_| {
                    let count = Signal::new(1);
                    provide_context(Count(count));
                    Rc::new(Counting {
                        index: 0,
                        count: Some(count),
                    })
                },
                |_| {
                    Rc::new(Counting {
                        index: 1,
                        count: None,
                    })
                },
            ],
            hosts: Vec::new(),
            first: Address::new("stand-in", "a"),
            font: Font {
                family: "Rho Font".to_owned(),
                weight: 400,
            },
            theme: Theme::OkSolarP3,
        });
        rsx! {}
    }

    /// A system is asked again only when what its claims read moves, and
    /// the move wakes the rank; the ledger, which holds the marks, moving
    /// asks every system.
    #[test]
    fn only_a_system_whose_reads_moved_is_asked_again() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let _entered = runtime.enter();
        let mut dom = VirtualDom::new(window);
        dom.rebuild_in_place();
        let frame: Frame = dom.in_scope(ScopeId::APP, consume_context);
        let Count(mut count) = dom.in_scope(ScopeId::APP, consume_context);
        let (woke, mut moved) = futures::channel::mpsc::unbounded();
        let mut claimed = dom.in_scope(ScopeId::APP, || Claimed::new(woke));
        let claims = |claimed: &mut Claimed| dom.in_runtime(|| claimed.claims(frame).len());

        assert_eq!(claims(&mut claimed), 2);
        assert_eq!(asked(), [1, 1]);
        assert_eq!(claims(&mut claimed), 2, "kept");
        assert_eq!(asked(), [1, 1], "nothing moved, nothing is asked");
        assert!(moved.try_recv().is_err());

        dom.in_runtime(|| count.set(3));
        assert!(moved.try_recv().is_ok(), "the move wakes the rank");
        assert_eq!(claims(&mut claimed), 4);
        assert_eq!(asked(), [2, 1], "only the system that read it");

        dom.in_runtime(|| {
            frame
                .attention()
                .write()
                .skips
                .clear(&Address::new("stand-in", "0-0"))
        });
        assert_eq!(claims(&mut claimed), 4);
        assert_eq!(asked(), [3, 2], "every claim follows the ledger");
    }
}
