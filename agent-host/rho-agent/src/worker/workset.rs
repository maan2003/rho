//! Retained workset execution, independent of loaded agents.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::Context as _;
use tokio::sync::mpsc;

use crate::ipc::transport::{Port, Sender};
use crate::ipc::workset::{Action, Attach, Message, Reply, decode, encode};

/// Root-owned retained execution, independent of loaded agent handles.
pub(crate) struct Execution {
    pub terminals: Arc<crate::worker::terminal::TerminalRegistry>,
    pub clients: Arc<Mutex<HashMap<Port, mpsc::Sender<bytes::Bytes>>>>,
}
impl Execution {
    pub async fn action(&self, action: Action) -> anyhow::Result<Reply> {
        Ok(match action {
            Action::Desktop { agent, session } => {
                anyhow::ensure!(
                    !session.is_empty()
                        && session
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
                    "invalid desktop session name"
                );
                let runtime =
                    std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is required")?;
                const NO_DESKTOP: &str =
                    "No desktop is running for this agent; ask the agent to open an application";
                // The directory is named by the handle the agent had when it
                // started the desktop, so find it by id.
                let mut agents = tokio::fs::read_dir(
                    std::path::PathBuf::from(runtime).join("rho-desktop/agents"),
                )
                .await
                .context(NO_DESKTOP)?;
                let mut directory = None;
                while let Some(entry) = agents.next_entry().await? {
                    if entry
                        .file_name()
                        .to_str()
                        .and_then(rho_agent_types::parse_full_handle)
                        == Some(agent)
                    {
                        directory = Some(entry.path());
                        break;
                    }
                }
                let descriptor: serde_json::Value = serde_json::from_slice(
                    &tokio::fs::read(
                        directory
                            .context(NO_DESKTOP)?
                            .join(format!("{session}.json")),
                    )
                    .await
                    .context(NO_DESKTOP)?,
                )?;
                Reply::Desktop {
                    socket: descriptor["socket"]
                        .as_str()
                        .context("desktop descriptor missing socket")?
                        .to_owned(),
                }
            }
            Action::DesktopList => Reply::DesktopSessions(desktop_sessions().await?),
            Action::TerminalList => Reply::Terminals(
                self.terminals
                    .list()
                    .await
                    .into_iter()
                    .map(|entry| rho_terminal::protocol::TerminalInfo {
                        agent: entry.agent_id.encoded(),
                        terminal_id: entry.terminal_id,
                        title: entry.title.unwrap_or_default(),
                        cols: entry.cols,
                        rows: entry.rows,
                        clients: entry.clients as u32,
                    })
                    .collect(),
            ),
        })
    }

    pub async fn attach(
        self: &Arc<Self>,
        port: Port,
        attach: Attach,
        sender: Sender,
        mut incoming: mpsc::Receiver<bytes::Bytes>,
    ) -> anyhow::Result<()> {
        match attach {
            Attach::Terminal {
                agent,
                terminal,
                create,
                cols,
                rows,
                cwd,
                shell,
            } => {
                let mut client = if create {
                    self.terminals
                        .create(
                            agent,
                            terminal,
                            cols,
                            rows,
                            crate::worker::terminal::TerminalSpawn { cwd, shell },
                        )
                        .await?
                } else {
                    self.terminals.attach(agent, terminal, cols, rows).await?
                };
                sender
                    .send(
                        Port::Workset,
                        encode(&Message::Reply {
                            id: match port {
                                Port::Terminal(id) => id,
                                _ => unreachable!(),
                            },
                            body: Reply::Done,
                        })?,
                    )
                    .await?;
                let output = async {
                    while let Some(frame) = client.frames.recv().await {
                        sender.send(port, encode(&frame)?).await?;
                    }
                    Ok::<(), anyhow::Error>(())
                };
                let input = async {
                    while let Some(bytes) = incoming.recv().await {
                        use rho_terminal::protocol::TermClientFrame as F;

                        use crate::worker::terminal::ClientInput as I;
                        let input = match decode::<F>(&bytes)? {
                            F::Input(bytes) => I::Bytes(bytes),
                            F::Resize { cols, rows } => I::Resize { cols, rows },
                            F::Keystroke(key) => I::Keystroke(key),
                            F::Paste(text) => I::Paste(text),
                            F::Scroll {
                                lines,
                                col,
                                row,
                                ctrl,
                                alt,
                                shift,
                            } => I::Scroll {
                                lines,
                                col,
                                row,
                                ctrl,
                                alt,
                                shift,
                            },
                        };
                        if client.input.send(input).is_err() {
                            break;
                        }
                    }
                    Ok::<(), anyhow::Error>(())
                };
                tokio::select! { result = output => result, result = input => result }
            }
        }
    }
}

// Advertisements are ephemeral: starting a desktop atomically publishes one,
// orderly stop removes it, and the lifetime lock excludes leftovers after a
// crash.
async fn desktop_sessions() -> anyhow::Result<Vec<rho_desktop_client::protocol::DesktopSession>> {
    let mut sessions = Vec::new();
    #[cfg(target_os = "linux")]
    {
        let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
            return Ok(sessions);
        };
        let root = std::path::PathBuf::from(runtime).join("rho-desktop/agents");
        let mut agents = match tokio::fs::read_dir(root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(sessions),
            Err(error) => return Err(error.into()),
        };
        while let Some(agent) = agents.next_entry().await? {
            if !agent.file_type().await?.is_dir() {
                continue;
            }
            let mut entries = match tokio::fs::read_dir(agent.path()).await {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            while let Some(entry) = entries.next_entry().await? {
                if entry
                    .path()
                    .extension()
                    .is_none_or(|extension| extension != "json")
                {
                    continue;
                }
                let Ok(bytes) = tokio::fs::read(entry.path()).await else {
                    continue;
                };
                let Ok(advertisement) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                    continue;
                };
                let (Some(owner), Some(name), Some(_socket)) = (
                    advertisement["agent"].as_str(),
                    advertisement["name"].as_str(),
                    advertisement["socket"].as_str(),
                ) else {
                    continue;
                };
                if agent.file_name() != owner
                    || entry.file_name() != format!("{name}.json").as_str()
                {
                    continue;
                }
                // The directory is named by the agent's `$RHO_AGENT_ID`, a
                // handle; the protocol names agents by their bare id.
                let Some(owner) = rho_agent_types::parse_full_handle(owner) else {
                    continue;
                };
                // The compositor holds this lock from before publishing until
                // shutdown. Checking it cannot block on a full socket backlog.
                use std::os::fd::AsRawFd;
                let Ok(lock) = tokio::fs::File::open(entry.path().with_extension("lock")).await
                else {
                    continue;
                };
                if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0
                    && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
                {
                    sessions.push(rho_desktop_client::protocol::DesktopSession {
                        agent: owner.encoded(),
                        name: name.to_owned(),
                    });
                }
            }
        }
    }
    sessions.sort();
    sessions.dedup();
    Ok(sessions)
}
