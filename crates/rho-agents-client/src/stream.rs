//! One host's agents session: the host's directory, rows and live tails to
//! the model, and the model's follows and the window's focus back
//! to the host. The agent log pages a follow needs are read here too, on
//! streams of their own, so everything the model hears of a host comes in
//! one order.
//!
//! The host opens it on every connection
//! ([`rho_agent_hosts::HostStream`]); what is said on it and where its frames
//! go are this crate's.

use std::sync::{Arc, Mutex};

use futures::StreamExt as _;
use futures::channel::mpsc as futures_mpsc;
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use rho_agent_hosts::{Dialer, HostStream};
use rho_agent_types::{AgentId, Wpos};
use rho_rpc::protocol::{read_frame, write_frame, write_open};

use crate::HostId;
use crate::model::ToModel;
use crate::protocol::worksets::{self, AgentLogPage, ClientFrame, LogNext, ServerFrame};

/// What reaches the model from one host.
#[derive(Debug)]
pub enum AgentFrame {
    /// A frame of the host's session.
    Server(ServerFrame),
    /// One page of an agent's log that the model asked for, from the read
    /// it named.
    Log {
        agent: AgentId,
        read: ReadId,
        page: AgentLogPage,
    },
    /// Reading an agent's log stopped short; the model asks again when the
    /// stream opens again.
    LogFailed { agent: AgentId, read: ReadId },
    /// The connection ended, or never opened: every read on it has
    /// stopped, and nothing comes until the host says `Hello` again.
    Closed,
}

impl From<ServerFrame> for AgentFrame {
    fn from(frame: ServerFrame) -> Self {
        Self::Server(frame)
    }
}

/// An agents-stream frame tagged with the host it came from.
pub struct AgentEvent {
    pub host: HostId,
    pub frame: AgentFrame,
}

/// One read of an agent's log, as the model numbers them: a page of a read
/// it gave up on is not one of the read it waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadId(pub(crate) u64);

pub(crate) enum Command {
    Frame(ClientFrame),
    ReadLog {
        agent: AgentId,
        read: ReadId,
        from: Wpos,
    },
}

/// What this client says down one host's agents stream. Whatever is
/// queued while the stream is down is dropped when it opens again: the
/// model says its follows again to each new stream. The focus is state,
/// so each new stream is told it whole.
#[derive(Clone)]
pub struct AgentCommands {
    commands: futures_mpsc::UnboundedSender<Command>,
    focus: Arc<Mutex<Option<Vec<AgentId>>>>,
}

impl AgentCommands {
    pub fn send(&self, frame: ClientFrame) {
        let _ = self.commands.unbounded_send(Command::Frame(frame));
    }

    /// Reads an agent's log from `from` to its end, page by page, each
    /// page to the model as [`AgentFrame::Log`].
    pub(crate) fn read_log(&self, agent: AgentId, read: ReadId, from: Wpos) {
        let _ = self
            .commands
            .unbounded_send(Command::ReadLog { agent, read, from });
    }

    /// The agents whose live frames this host should stream: every open
    /// pane, replaced wholesale. The set the host already has is not sent
    /// again.
    pub fn focus(&self, agent_ids: Vec<AgentId>) {
        let mut focus = self.focus.lock().unwrap();
        if focus.as_ref() == Some(&agent_ids) {
            return;
        }
        *focus = Some(agent_ids.clone());
        drop(focus);
        self.send(ClientFrame::Focus { agent_ids });
    }
}

/// One host's agents stream, as the host keeps it across reconnects.
pub(crate) struct AgentStream {
    host: HostId,
    model: futures_mpsc::UnboundedSender<ToModel>,
    pub(crate) commands: Arc<tokio::sync::Mutex<futures_mpsc::UnboundedReceiver<Command>>>,
    focus: Arc<Mutex<Option<Vec<AgentId>>>>,
}

impl AgentStream {
    pub(crate) fn new(
        host: HostId,
        model: futures_mpsc::UnboundedSender<ToModel>,
    ) -> (Self, AgentCommands) {
        let (commands, commands_rx) = futures_mpsc::unbounded();
        let focus = Arc::new(Mutex::new(None));
        let stream = Self {
            host,
            model,
            commands: Arc::new(tokio::sync::Mutex::new(commands_rx)),
            focus: focus.clone(),
        };
        (stream, AgentCommands { commands, focus })
    }
}

/// An agent's log from `from` to its end, each page to the model as it
/// comes. Ends early, with `LogFailed`, when a page cannot be read.
async fn read_log(
    dialer: Dialer,
    host: HostId,
    model: futures_mpsc::UnboundedSender<ToModel>,
    agent: AgentId,
    read: ReadId,
    mut from: Wpos,
) {
    loop {
        let page = async {
            let mut stream = dialer
                .open(<worksets::AgentLog as rho_rpc::protocol::Call>::PRIORITY)
                .await?;
            rho_rpc::protocol::call(&mut stream, worksets::AgentLog { agent, from }).await
        };
        let frame = match page.await {
            Ok(page) => {
                let next = page.next;
                let frame = AgentFrame::Log { agent, read, page };
                if model
                    .unbounded_send(ToModel::Event(AgentEvent { host, frame }))
                    .is_err()
                {
                    return;
                }
                match next {
                    LogNext::Page(next) => {
                        from = next;
                        continue;
                    }
                    LogNext::Follow(_) => return,
                }
            }
            Err(error) => {
                tracing::warn!(agent = %agent.encoded(), "reading the agent log failed: {error:#}");
                AgentFrame::LogFailed { agent, read }
            }
        };
        let _ = model.unbounded_send(ToModel::Event(AgentEvent { host, frame }));
        return;
    }
}

impl HostStream for AgentStream {
    fn name(&self) -> &'static str {
        "agents"
    }

    /// The host's frames to the model, this client's frames to the host,
    /// for as long as the connection lasts. Ends with an error when either
    /// direction does.
    fn run(&self, dialer: Dialer) -> BoxFuture<'static, anyhow::Result<()>> {
        let host = self.host;
        let model = self.model.clone();
        let commands = self.commands.clone();
        let focus = self.focus.clone();
        Box::pin(async move {
            let session = async {
                // Bulk priority: a catch-up must not hold up anything
                // interactive.
                let mut socket = dialer.open(None).await?;
                write_open(&mut socket, &worksets::Open::Session).await?;
                let (mut reader, mut writer) = tokio::io::split(socket);
                let mut commands = commands.lock().await;
                while commands.try_recv().is_ok() {}
                let focus = focus.lock().unwrap().clone();
                if let Some(agent_ids) = focus {
                    write_frame(&mut writer, &ClientFrame::Focus { agent_ids }).await?;
                }
                let read = async {
                    loop {
                        let frame = read_frame::<_, ServerFrame>(&mut reader).await?;
                        let event = ToModel::Event(AgentEvent {
                            host,
                            frame: frame.into(),
                        });
                        if model.unbounded_send(event).is_err() {
                            return Ok(());
                        }
                    }
                };
                let write = async {
                    let mut reads = FuturesUnordered::new();
                    loop {
                        tokio::select! {
                            command = commands.next() => match command {
                                Some(Command::Frame(frame)) => write_frame(&mut writer, &frame).await?,
                                Some(Command::ReadLog { agent, read, from }) => reads.push(read_log(
                                    dialer.clone(),
                                    host,
                                    model.clone(),
                                    agent,
                                    read,
                                    from,
                                )),
                                None => return anyhow::Ok(()),
                            },
                            Some(()) = reads.next(), if !reads.is_empty() => {}
                        }
                    }
                };
                tokio::select! {
                    result = read => result,
                    result = write => result,
                }
            };
            let result = session.await;
            // The reads it carried end with it.
            let _ = model.unbounded_send(ToModel::Event(AgentEvent {
                host,
                frame: AgentFrame::Closed,
            }));
            result
        })
    }
}
