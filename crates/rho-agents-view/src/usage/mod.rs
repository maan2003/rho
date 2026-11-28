//! What the agents have spent, as charts.
//!
//! Which chart and what each host answered for it are
//! [`rho_agents_client::charts`]'s (`SPEC-usage-addresses`). The chart screen
//! switches window and picture in place ([`UsageSurface`]): the frame puts
//! the other chart where this one stood among the recent places
//! ([`rho_frame::Frame::replace`]), so switching adds no place to `tab`
//! back through, and what is restored after a restart is the chart in
//! view. The agents system
//! asks every attached host for the series a chart needs when it opens and
//! keeps the answers in a [`Usage`]; a [`UsageSurface`] observes the system
//! and paints the merge.
//!
//! Every number painted comes from `rho_agents_client::usage`, which
//! reduces a series to the width of the chart once, when the series
//! arrives or the window resizes; a frame walks the reduced points and
//! nothing else.

mod paint;
mod surface;

pub use rho_agents_client::charts::{Chart, Days, Request, Usage, UsageChart};
use rho_frame::Spelling;
pub use surface::UsageSurface;

/// `open usage`: the first chart.
pub static OPEN_USAGE: Spelling = Spelling {
    name: "open usage",
    aliases: &[
        ("usage", 9),
        ("rate limit", 8),
        ("quota", 8),
        ("allowance", 7),
        ("spend", 6),
        ("cost", 6),
        ("chart", 5),
    ],
    argument: None,
};

/// What moved in what the system holds for the charts: the surfaces it
/// concerns draw again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageMoved {
    /// Quota history or the active accounts: every rate-limit chart.
    Quota,
    /// One chart's series.
    Series(UsageChart),
    /// A host went, and everything it said with it.
    Host,
    /// A host connected, or came back. A chart open now asks again: what it
    /// asked while the host was away failed, and nothing else asks for it.
    Connected,
}

impl UsageMoved {
    pub fn concerns(self, chart: UsageChart) -> bool {
        match self {
            Self::Quota => chart.chart == Chart::RateLimit,
            Self::Series(moved) => moved == chart,
            Self::Host | Self::Connected => true,
        }
    }
}
