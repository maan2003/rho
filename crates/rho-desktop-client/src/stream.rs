//! Each host's desktops stream: the desktops the host's agents run,
//! whole, each time they change.

use std::collections::HashMap;
use std::sync::Arc;

use futures::channel::mpsc as futures_mpsc;
use futures::future::BoxFuture;
use rho_agent_hosts::{Dialer, HostId, HostStream};
use rho_rpc::protocol::{read_frame, write_open};

use crate::protocol::{DesktopSession, Open};

/// Every attached host's desktops, as each last said; a host that has not
/// said yet has none listed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Desktops(HashMap<HostId, Vec<DesktopSession>>);

impl Desktops {
    pub fn heard(&mut self, DesktopsEvent { host, sessions }: DesktopsEvent) {
        self.0.insert(host, sessions);
    }

    pub fn forget(&mut self, host: HostId) {
        self.0.remove(&host);
    }

    /// Every desktop of every host, with its host.
    pub fn all(&self) -> impl Iterator<Item = (HostId, &DesktopSession)> {
        self.0
            .iter()
            .flat_map(|(host, sessions)| sessions.iter().map(move |session| (*host, session)))
    }

    /// The desktops `host` runs; `None` until it has said.
    pub fn of_host(&self, host: HostId) -> Option<&[DesktopSession]> {
        self.0.get(&host).map(Vec::as_slice)
    }
}

/// A host's desktops, as it now has them.
pub struct DesktopsEvent {
    pub host: HostId,
    pub sessions: Vec<DesktopSession>,
}

/// Every attached host's desktops stream, to one channel.
pub struct DesktopStreams {
    events: futures_mpsc::UnboundedSender<DesktopsEvent>,
}

impl DesktopStreams {
    /// No host yet; the receiver hears every host's desktops.
    pub fn new() -> (Self, futures_mpsc::UnboundedReceiver<DesktopsEvent>) {
        let (events, events_rx) = futures_mpsc::unbounded();
        (Self { events }, events_rx)
    }

    /// The desktops stream for a host just attached, for the host to open
    /// on every connection.
    pub fn stream(&self, host: HostId) -> Arc<dyn HostStream> {
        Arc::new(DesktopsStream {
            host,
            events: self.events.clone(),
        })
    }
}

struct DesktopsStream {
    host: HostId,
    events: futures_mpsc::UnboundedSender<DesktopsEvent>,
}

impl HostStream for DesktopsStream {
    fn name(&self) -> &'static str {
        "desktops"
    }

    fn run(&self, dialer: Dialer) -> BoxFuture<'static, anyhow::Result<()>> {
        let host = self.host;
        let events = self.events.clone();
        Box::pin(async move {
            let mut stream = dialer.open(None).await?;
            write_open(&mut stream, &Open::Sessions).await?;
            loop {
                let sessions: Vec<DesktopSession> = read_frame(&mut stream).await?;
                if events
                    .unbounded_send(DesktopsEvent { host, sessions })
                    .is_err()
                {
                    return Ok(());
                }
            }
        })
    }
}
