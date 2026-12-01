//! One host's mail session: the host's log to whoever folds it, and what
//! the user did in the mail to the host, on call streams of their own.
//!
//! The host opens the session on every connection
//! ([`rho_agent_hosts::HostStream`]); what is said on it and where its
//! frames go are this crate's.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::channel::mpsc as futures_mpsc;
use futures::future::BoxFuture;
use rho_agent_hosts::{Dialer, HostId, HostStream};
use rho_agent_types::{ChatRecord, ChatSeq, EndpointId, MessageId, RuntimeCatalogue, ThreadWork};
use rho_rpc::protocol::{Answer, Call, read_frame, write_frame, write_open};

use crate::protocol::{ClientFrame, Open, ServerFrame};

/// What reaches the fold from one host.
#[derive(Debug)]
pub enum MailEvent {
    /// The session opened: whose log the host carries and how far it
    /// goes. `fresh` says the copy held here was not of this log and was
    /// dropped: the records that follow start from the beginning.
    Hello {
        host: HostId,
        /// Whose log: the host's iroh identity.
        endpoint: EndpointId,
        head: ChatSeq,
        fresh: bool,
        /// The runtimes the host offers.
        runtimes: RuntimeCatalogue,
    },
    /// A run of the log, oldest first.
    Records {
        host: HostId,
        records: Vec<ChatRecord>,
    },
    /// A replacement snapshot of the host's ephemeral thread threads.
    Work {
        host: HostId,
        threads: Vec<(MessageId, ThreadWork)>,
    },
    /// The session ended; it opens again with the connection.
    Closed { host: HostId },
}

/// Where this client stands in each log, by the identity of the host that
/// keeps it: what a session is asked to send from. Shared between the
/// sessions, which read it on their hello, and whoever folds the records,
/// who moves it. A log is named by its seed and not by the connection, so
/// a host attached under a new name goes on from where its copy stands.
#[derive(Clone, Default)]
pub struct Cursors(Arc<Mutex<HashMap<EndpointId, ChatSeq>>>);

impl Cursors {
    pub fn new(held: impl IntoIterator<Item = (EndpointId, ChatSeq)>) -> Self {
        Self(Arc::new(Mutex::new(held.into_iter().collect())))
    }

    pub fn get(&self, host: EndpointId) -> ChatSeq {
        self.0
            .lock()
            .unwrap()
            .get(&host)
            .copied()
            .unwrap_or(ChatSeq::ZERO)
    }

    /// The newest record held of a log; a session asks for everything
    /// after it.
    pub fn advance(&self, host: EndpointId, to: ChatSeq) {
        let mut held = self.0.lock().unwrap();
        let at = held.entry(host).or_insert(ChatSeq::ZERO);
        *at = (*at).max(to);
    }

    /// Back to nothing: the host's log is not the one the copy holds.
    pub fn reset(&self, host: EndpointId) {
        self.0.lock().unwrap().remove(&host);
    }
}

/// One host's mail session, as the host keeps it across reconnects.
pub struct MailStream {
    host: HostId,
    cursors: Cursors,
    events: futures_mpsc::UnboundedSender<MailEvent>,
}

impl MailStream {
    pub fn new(
        host: HostId,
        cursors: Cursors,
        events: futures_mpsc::UnboundedSender<MailEvent>,
    ) -> Self {
        Self {
            host,
            cursors,
            events,
        }
    }
}

impl HostStream for MailStream {
    fn name(&self) -> &'static str {
        "mail"
    }

    /// `Hello`, then the log after the cursor and each new record, for as
    /// long as the connection lasts.
    fn run(&self, dialer: Dialer) -> BoxFuture<'static, anyhow::Result<()>> {
        let host = self.host;
        let cursors = self.cursors.clone();
        let events = self.events.clone();
        Box::pin(async move {
            // Bulk priority: a catch-up must not hold up anything interactive.
            let mut socket = dialer.open(None).await?;
            write_open(&mut socket, &Open::Session).await?;
            let result = async {
                let ServerFrame::Hello {
                    head,
                    host: endpoint,
                    runtimes,
                } = read_frame(&mut socket).await?
                else {
                    anyhow::bail!("the mail session did not open with its hello");
                };
                // A copy that stands past the host's head is of some other
                // log (the host's database was replaced): it starts over.
                let mut since = cursors.get(endpoint);
                let fresh = since > head;
                if fresh {
                    cursors.reset(endpoint);
                    since = ChatSeq::ZERO;
                }
                if events
                    .unbounded_send(MailEvent::Hello {
                        host,
                        endpoint,
                        head,
                        fresh,
                        runtimes,
                    })
                    .is_err()
                {
                    return Ok(());
                }
                write_frame(&mut socket, &ClientFrame::Follow { since }).await?;
                loop {
                    let frame = read_frame::<_, ServerFrame>(&mut socket).await?;
                    let event = match frame {
                        ServerFrame::Messages { records } => MailEvent::Records { host, records },
                        ServerFrame::Work { threads } => MailEvent::Work { host, threads },
                        ServerFrame::Hello { .. } => continue,
                    };
                    if events.unbounded_send(event).is_err() {
                        return Ok(());
                    }
                }
            }
            .await;
            let _ = events.unbounded_send(MailEvent::Closed { host });
            result
        })
    }
}

/// One call to a host's mail, on a stream of its own.
pub async fn call<C: Call>(dialer: &Dialer, call: C) -> anyhow::Result<C::Reply> {
    query(dialer, call).await?.into_result()
}

/// How long a host has to take a call's stream, and then to answer it
/// once it has the call: past it, the call is a transport failure, and a
/// post goes again ([`crate::mailbox::Then::Retry`]). Sending the call
/// has no limit, as a post's images take as long as the link needs.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);

/// A transport failure and a received refusal are different outcomes for
/// a durable post: only the former may have reached the host.
pub(crate) async fn query<C: Call>(dialer: &Dialer, call: C) -> anyhow::Result<Answer<C::Reply>> {
    let silent = || anyhow::anyhow!("the host did not answer in {}s", ANSWER_WITHIN.as_secs());
    let mut stream = tokio::time::timeout(ANSWER_WITHIN, dialer.open(C::PRIORITY))
        .await
        .map_err(|_| silent())??;
    write_open(&mut stream, &call.open()).await?;
    tokio::time::timeout(ANSWER_WITHIN, read_frame(&mut stream))
        .await
        .map_err(|_| silent())?
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{ChatSeq, MessageId};

    use super::*;
    use crate::protocol::TagThread;

    fn tag() -> TagThread {
        TagThread {
            thread: MessageId(ChatSeq(4)),
            labels: Vec::new(),
        }
    }

    /// A host that takes a call and says nothing is not reached once the
    /// wait is over, so a post goes again; one that answers within it is
    /// heard, however slow.
    #[tokio::test(start_paused = true)]
    async fn a_call_its_host_never_answers_fails_after_the_wait() {
        let (host, mut streams) = tokio::sync::mpsc::unbounded_channel();
        let dialer = Dialer::InProcess(host);
        let started = tokio::time::Instant::now();
        let silent = query(&dialer, tag()).await;
        let error = silent.expect_err("no answer is a transport failure");
        assert_eq!(error.to_string(), "the host did not answer in 30s");
        assert_eq!(started.elapsed(), ANSWER_WITHIN);
        // It held the stream all along: silence, not a closed stream.
        let _held = streams.recv().await.expect("the call reached the host");

        let slow = tokio::spawn(async move {
            let mut stream = streams.recv().await.unwrap();
            tokio::time::sleep(ANSWER_WITHIN - Duration::from_secs(1)).await;
            rho_rpc::protocol::write_frame(&mut stream, &Answer::<()>::Done(()))
                .await
                .unwrap();
            stream
        });
        let answer = query(&dialer, tag()).await.expect("answered in time");
        assert!(matches!(answer, Answer::Done(())));
        drop(slow.await);
    }
}
