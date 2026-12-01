//! What a host says of main pushes, heard by a window
//! (`product/agents.md`, `flow Allow main pushes`): one [`HostStream`] per
//! host, which hears the host's [`MainPushes`] whenever they change. The
//! leases are the host's, which enforces them; a window only shows them
//! and asks the host to grant or end one.

use std::sync::Arc;

use futures::channel::mpsc as futures_mpsc;
use futures::future::BoxFuture;
use rho_rpc::protocol::{read_frame, write_open};

use crate::protocol::{MainPushes, Open as HostOpen};
use crate::{Dialer, HostId, HostStream};

/// What one host now says of main pushes; `None` once its stream has gone,
/// when the window knows nothing of them until it is back.
#[derive(Debug)]
pub struct MainPushEvent {
    pub host: HostId,
    pub heard: Option<MainPushes>,
}

/// The streams of every attached host, which all tell one receiver.
pub struct MainPushStreams {
    events: futures_mpsc::UnboundedSender<MainPushEvent>,
}

impl MainPushStreams {
    /// No host yet; the receiver hears every host.
    pub fn new() -> (Self, futures_mpsc::UnboundedReceiver<MainPushEvent>) {
        let (events, received) = futures_mpsc::unbounded();
        (Self { events }, received)
    }

    /// The stream for a host just attached, opened on every connection.
    pub fn stream(&self, host: HostId) -> Arc<dyn HostStream> {
        Arc::new(MainPushStream {
            host,
            events: self.events.clone(),
        })
    }
}

struct MainPushStream {
    host: HostId,
    events: futures_mpsc::UnboundedSender<MainPushEvent>,
}

/// Says the host is not heard when the stream's future goes, however it
/// goes.
struct Lost {
    host: HostId,
    events: futures_mpsc::UnboundedSender<MainPushEvent>,
}

impl Drop for Lost {
    fn drop(&mut self) {
        let _ = self.events.unbounded_send(MainPushEvent {
            host: self.host,
            heard: None,
        });
    }
}

impl HostStream for MainPushStream {
    fn name(&self) -> &'static str {
        "main pushes"
    }

    fn run(&self, dialer: Dialer) -> BoxFuture<'static, anyhow::Result<()>> {
        let host = self.host;
        let events = self.events.clone();
        Box::pin(async move {
            let _lost = Lost {
                host,
                events: events.clone(),
            };
            let mut stream = dialer.open(Some(1)).await?;
            write_open(&mut stream, &HostOpen::MainPushes).await?;
            loop {
                let heard: MainPushes = read_frame(&mut stream).await?;
                if events
                    .unbounded_send(MainPushEvent {
                        host,
                        heard: Some(heard),
                    })
                    .is_err()
                {
                    return Ok(());
                }
            }
        })
    }
}
