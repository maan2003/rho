//! What every raw place stands on: the link to its host, and the widget
//! painting again.

use std::time::Duration;

use dioxus_native::prelude::*;
use rho_agent_hosts::Link;
use rho_agent_hosts::hosts::HostStatus;
use rho_gui_frame::{Address, Frame, Here, Mode};

/// The link to the host `address` lives on, once the system that owns the
/// place names the host and the host is online: a link dials only then.
pub fn use_link(frame: Frame, address: Address) -> Memo<Option<LinkHandle>> {
    use_memo(move || {
        let host = frame
            .systems()
            .iter()
            .find_map(|system| system.host(&address))?;
        frame
            .hosts()
            .iter()
            .any(|view| view.id == host && view.status == HostStatus::Online)
            .then_some(())?;
        frame.link(host).map(LinkHandle)
    })
}

/// A host's link, compared by nothing: a new one is never a reason to
/// render again, and the dial takes the first.
#[derive(Clone)]
pub struct LinkHandle(pub Link);

impl PartialEq for LinkHandle {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// Asks a place's widget to paint again.
pub(crate) fn repaint(mut generation: Signal<u64>) {
    generation += 1;
}

/// How long a widget takes to record its scene, logged at `debug` every
/// [`PaintTimes::EVERY`] paints.
pub(crate) struct PaintTimes {
    what: &'static str,
    count: u32,
    total: Duration,
    worst: Duration,
}

impl PaintTimes {
    const EVERY: u32 = 120;

    pub(crate) fn new(what: &'static str) -> Self {
        Self {
            what,
            count: 0,
            total: Duration::ZERO,
            worst: Duration::ZERO,
        }
    }

    pub(crate) fn record(&mut self, took: Duration) {
        self.count += 1;
        self.total += took;
        self.worst = self.worst.max(took);
        if self.count == Self::EVERY {
            tracing::debug!(
                mean_us = (self.total / self.count).as_micros() as u64,
                worst_us = self.worst.as_micros() as u64,
                "{}",
                self.what
            );
            *self = Self::new(self.what);
        }
    }
}

/// An open by the user is to use the guest: each time the place is
/// opened ([`Here::opened`]), it goes live (`INS`) once `attached`. A
/// place restored at start, shown again because the one in front closed,
/// or attached again after a drop stays in the mode it is in, so keys
/// typed after a restart reach no site. A terminal or desktop never goes
/// live so: it is a pane, which comes into view in `NOR`.
pub fn use_live_when_opened(here: Here, attached: Memo<bool>) {
    let went_live = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(0u64)));
    use_effect(move || {
        let opened = (here.opened)();
        if attached() && opened > went_live.get() {
            went_live.set(opened);
            let mut mode = here.mode;
            mode.set(Mode::Insert);
        }
    });
}
