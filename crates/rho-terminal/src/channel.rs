//! Dialing a terminal on a host.

use std::future::Future;

use futures::channel::mpsc as futures_mpsc;
use rho_rpc::protocol::{Opened, read_frame, write_open};

use crate::protocol::{
    Open, TermClientFrame, TermServerFrame, TerminalInfo, TerminalList, TerminalOpen,
};

/// Dials a dedicated terminal stream to the agent's terminal
/// `terminal_id` on the host `link` reaches, and runs the handshake: it
/// attaches while that terminal runs and spawns it when it does not.
pub fn open(
    link: &rho_agent_hosts::Link,
    agent: String,
    terminal_id: u64,
    cols: u16,
    rows: u16,
) -> impl Future<Output = anyhow::Result<TerminalChannel>> + Send + 'static {
    link.run(move |dialer| dial_terminal(dialer, agent, terminal_id, cols, rows))
}

/// The running terminals on the host `link` reaches, of one agent when it
/// names one.
pub fn list(
    link: &rho_agent_hosts::Link,
    agent: Option<String>,
) -> impl Future<Output = anyhow::Result<Vec<TerminalInfo>>> + Send + 'static {
    link.run(move |dialer| dial_terminal_list(dialer, agent))
}

/// The id a fresh terminal of an agent takes: one past the highest of
/// those running, so it never collides with one.
pub fn next_terminal_id(running: &[TerminalInfo]) -> u64 {
    running
        .iter()
        .map(|info| info.terminal_id.saturating_add(1))
        .max()
        .unwrap_or(0)
}

/// Which terminal `open terminal` opens in a workset.
#[derive(Debug, PartialEq, Eq)]
pub enum TerminalPick<A> {
    /// Start the owner's terminal with this number, or attach to it.
    Start(u64),
    /// The one that runs.
    Open(A, u64),
    /// Several run: the user says which.
    Ask(Vec<(A, TerminalInfo)>),
}

/// What `open terminal` (or `new terminal`, with `new`) opens for `owner`,
/// given the terminals that run in its workset and whose each is.
pub fn pick_terminal<A: PartialEq + Clone>(
    owner: A,
    running: Vec<(A, TerminalInfo)>,
    new: bool,
) -> TerminalPick<A> {
    if new {
        let owned: Vec<TerminalInfo> = running
            .iter()
            .filter(|(agent, _)| *agent == owner)
            .map(|(_, info)| info.clone())
            .collect();
        return TerminalPick::Start(next_terminal_id(&owned));
    }
    match running.as_slice() {
        [] => TerminalPick::Start(0),
        [(agent, info)] => TerminalPick::Open(agent.clone(), info.terminal_id),
        _ => TerminalPick::Ask(running),
    }
}

/// One attached terminal: a dedicated stream carrying
/// [`crate::protocol`] frames after the handshake. Dropping the
/// owner cancels the attachment; the terminal keeps running in the agent host.
pub struct TerminalChannel {
    pub terminal_id: u64,
    pub frames: futures_mpsc::Receiver<anyhow::Result<TermServerFrame>>,
    pub input: futures_mpsc::Sender<TermClientFrame>,
    pub transport: rho_rpc::ChannelTask,
}

async fn dial_terminal_list(
    dialer: rho_agent_hosts::Dialer,
    agent: Option<String>,
) -> anyhow::Result<Vec<TerminalInfo>> {
    let mut stream = dialer
        .open(<TerminalList as rho_rpc::protocol::Call>::PRIORITY)
        .await?;
    rho_rpc::protocol::call(&mut stream, TerminalList { agent }).await
}

/// Dials a dedicated terminal stream to `terminal_id`: attach while it
/// runs, spawn it when it does not.
async fn dial_terminal(
    dialer: rho_agent_hosts::Dialer,
    agent: String,
    terminal_id: u64,
    cols: u16,
    rows: u16,
) -> anyhow::Result<TerminalChannel> {
    let running = dial_terminal_list(dialer.clone(), Some(agent.clone())).await?;
    let create = !running.iter().any(|info| info.terminal_id == terminal_id);
    let open = Open::Terminal {
        agent,
        terminal_id,
        open: if create {
            TerminalOpen::Create { attach: true }
        } else {
            TerminalOpen::Attach
        },
        cols,
        rows,
    };
    // Interactive streams outrank calls and sessions (priority 1 and below).
    let mut stream = dialer.open(Some(50)).await?;
    write_open(&mut stream, &open).await?;
    if let Opened::Refused { reason } = read_frame(&mut stream).await? {
        anyhow::bail!("{reason}")
    }

    let channel = stream.into_channel(rho_rpc::ChannelConfig {
        tx_limit: rho_rpc::protocol::MAX_FRAME_LEN,
        rx_limit: rho_rpc::protocol::MAX_FRAME_LEN,
        tx_capacity: 64,
        rx_capacity: 256,
    });
    let (input, frames, transport) = channel.into_parts();
    Ok(TerminalChannel {
        terminal_id,
        frames,
        input,
        transport,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(agent: &'static str, terminal_id: u64) -> (&'static str, TerminalInfo) {
        (
            agent,
            TerminalInfo {
                agent: agent.to_owned(),
                terminal_id,
                title: String::new(),
                cols: 80,
                rows: 24,
                clients: 0,
            },
        )
    }

    /// Every terminal that runs stays reachable: a second running one is
    /// never hidden behind the first.
    #[test]
    fn terminal_asks_when_more_than_one_runs() {
        let (lead, helper) = ("lead", "helper");
        assert_eq!(pick_terminal(lead, vec![], false), TerminalPick::Start(0));
        assert_eq!(
            pick_terminal(lead, vec![running(lead, 1)], false),
            TerminalPick::Open(lead, 1),
            "the one that runs, whatever its number"
        );
        let two = vec![running(lead, 0), running(helper, 0)];
        assert_eq!(
            pick_terminal(lead, two.clone(), false),
            TerminalPick::Ask(two),
            "a helper's terminal in the workset is as reachable as the lead's"
        );
        // A new one is numbered after the owner's own, not the helper's.
        let three = vec![running(lead, 0), running(lead, 4), running(helper, 9)];
        assert_eq!(pick_terminal(lead, three, true), TerminalPick::Start(5));
        assert_eq!(
            pick_terminal(helper, vec![running(lead, 3)], true),
            TerminalPick::Start(0)
        );
    }
}
