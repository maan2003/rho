//! Each host's running terminals, whole, each time they change
//! ([`Open::Running`]): what a window shows beside each thread.

use std::collections::HashMap;
use std::sync::Arc;

use futures::channel::mpsc as futures_mpsc;
use futures::future::BoxFuture;
use rho_agent_hosts::{Dialer, HostId, HostStream};
use rho_rpc::protocol::{read_frame, write_open};

use crate::protocol::{Open, TerminalInfo};

/// Every attached host's terminals, as each last said; a host that has
/// not said yet has none listed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Terminals(HashMap<HostId, Vec<TerminalInfo>>);

impl Terminals {
    pub fn heard(&mut self, TerminalsEvent { host, running }: TerminalsEvent) {
        self.0.insert(host, running);
    }

    pub fn forget(&mut self, host: HostId) {
        self.0.remove(&host);
    }

    /// Every terminal of every host, with its host.
    pub fn all(&self) -> impl Iterator<Item = (HostId, &TerminalInfo)> {
        self.0
            .iter()
            .flat_map(|(host, running)| running.iter().map(move |info| (*host, info)))
    }

    /// The terminals `host` runs; `None` until it has said.
    pub fn of_host(&self, host: HostId) -> Option<&[TerminalInfo]> {
        self.0.get(&host).map(Vec::as_slice)
    }
}

/// A host's terminals, as it now runs them.
pub struct TerminalsEvent {
    pub host: HostId,
    pub running: Vec<TerminalInfo>,
}

/// Every attached host's terminals stream, to one channel.
pub struct TerminalStreams {
    events: futures_mpsc::UnboundedSender<TerminalsEvent>,
}

impl TerminalStreams {
    /// No host yet; the receiver hears every host's terminals.
    pub fn new() -> (Self, futures_mpsc::UnboundedReceiver<TerminalsEvent>) {
        let (events, events_rx) = futures_mpsc::unbounded();
        (Self { events }, events_rx)
    }

    /// The terminals stream for a host just attached, for the host to
    /// open on every connection.
    pub fn stream(&self, host: HostId) -> Arc<dyn HostStream> {
        Arc::new(TerminalsStream {
            host,
            events: self.events.clone(),
        })
    }
}

struct TerminalsStream {
    host: HostId,
    events: futures_mpsc::UnboundedSender<TerminalsEvent>,
}

impl HostStream for TerminalsStream {
    fn name(&self) -> &'static str {
        "terminals"
    }

    fn run(&self, dialer: Dialer) -> BoxFuture<'static, anyhow::Result<()>> {
        let host = self.host;
        let events = self.events.clone();
        Box::pin(async move {
            let mut stream = dialer.open(None).await?;
            write_open(&mut stream, &Open::Running).await?;
            loop {
                let running: Vec<TerminalInfo> = read_frame(&mut stream).await?;
                if events
                    .unbounded_send(TerminalsEvent { host, running })
                    .is_err()
                {
                    return Ok(());
                }
            }
        })
    }
}
