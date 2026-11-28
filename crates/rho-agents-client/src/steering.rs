//! What steering an agent says and offers, whichever window steers it
//! (`agents.Agent`): why its host cannot take a command now, the runtimes
//! it may switch to, and what the echo says once turns are taken back.

use rho_agent_hosts::HostStatus;
use rho_agent_types::{Activity, Rewind, RuntimeCatalogue};

use crate::protocol::transcript::RuntimeKind;

/// The agent's host was detached, or never attached.
pub const NOT_ATTACHED: &str = "the agent's host is not attached";
/// The agent's host is attached but away now: it comes back by itself.
pub const AWAY: &str = "the agent's host is away";

/// What the echo line says when an agent's host cannot take a command now,
/// given how the frame last heard the host: `None` when it is not attached.
/// Only a host that is online takes one; a host that dials, reconnects or
/// does not trust this device yet is away for now.
pub fn unreachable(status: Option<&HostStatus>) -> Option<&'static str> {
    match status {
        None => Some(NOT_ATTACHED),
        Some(HostStatus::Online) => None,
        Some(
            HostStatus::Connecting
            | HostStatus::Recovering(_)
            | HostStatus::Disconnected(_)
            | HostStatus::Unenrolled(_),
        ) => Some(AWAY),
    }
}

/// The other kind is offered only where no conversation would be lost.
/// The runtime already in use is not a change. The host's order puts its
/// usual runtimes first.
pub fn switchable(
    catalogue: &RuntimeCatalogue,
    kind: RuntimeKind,
    current: &str,
    can_change_kind: bool,
) -> Vec<String> {
    catalogue
        .choices
        .iter()
        .filter(|choice| choice.kind == kind || can_change_kind)
        .map(|choice| choice.label.as_str())
        .filter(|label| *label != current)
        .map(str::to_owned)
        .collect()
}

/// What the echo says once `turns` of the turns of the agent called `label`
/// are taken back: it does nothing until the user writes.
pub fn rewound(label: &str, back: Rewind, taken_back: &[String]) -> String {
    let turns = match back {
        Rewind::Turns(1) => "one turn".to_owned(),
        Rewind::Turns(turns) => format!("{turns} turns"),
        Rewind::After(_) => "to the step".to_owned(),
    };
    let mut echo = format!("rewound {turns}: {label}");
    if let Some(words) = taken_back.first() {
        echo.push_str(&format!(
            " · took back \"{}\"",
            crate::steps::preview(words)
        ));
        if taken_back.len() > 1 {
            echo.push_str(&format!(" and {} more", taken_back.len() - 1));
        }
    }
    echo.push_str(" · waiting for you");
    echo
}

/// How much an agent doing this wants looking at: lower is more. Work in
/// motion outweighs waiting: an agent between turns waits too, and an ask
/// reaches the user as a card anyway.
pub fn pressing(activity: Activity) -> u8 {
    match activity {
        Activity::Failed | Activity::Lost => 0,
        Activity::Retrying => 1,
        Activity::Working => 2,
        Activity::Waiting => 3,
        Activity::Archived => 4,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// A host that is attached but away is told apart from one that is not
    /// attached: the first comes back by itself, the second needs the user.
    #[test]
    fn an_attached_host_that_does_not_answer_is_away_and_a_missing_one_is_not_attached() {
        assert_eq!(unreachable(None), Some(NOT_ATTACHED));
        assert_eq!(unreachable(Some(&HostStatus::Online)), None);
        for away in [
            HostStatus::Connecting,
            HostStatus::Recovering(Duration::from_secs(12)),
            HostStatus::Disconnected("timed out".into()),
            HostStatus::Unenrolled("rho enroll …".into()),
        ] {
            assert_eq!(unreachable(Some(&away)), Some(AWAY), "{away:?}");
        }
        assert_ne!(NOT_ATTACHED, AWAY);
    }

    #[test]
    fn rewind_echo_uses_the_host_receipt_not_the_transcripts_current_text() {
        let earlier = "Could you clarify the timer?";
        assert_eq!(
            rewound("eng-ka35", Rewind::Turns(1), &[earlier.into()]),
            "rewound one turn: eng-ka35 · took back \"Could you clarify the timer?\" · waiting for you"
        );
        assert_eq!(
            rewound("eng-ka35", Rewind::Turns(2), &[]),
            "rewound 2 turns: eng-ka35 · waiting for you"
        );
    }

    fn catalogue() -> RuntimeCatalogue {
        let choice = |label: &str, kind, usual| rho_agent_types::RuntimeChoice {
            label: rho_agent_types::RuntimeLabel::parse(label).unwrap(),
            kind,
            usual,
        };
        // Not this build's list: the prompt offers what the host said.
        RuntimeCatalogue {
            choices: vec![
                choice("sol-high", RuntimeKind::Rho, true),
                choice("opus-high", RuntimeKind::Claude, true),
                choice("sol-low", RuntimeKind::Rho, false),
                choice("sonnet-low", RuntimeKind::Claude, false),
            ],
        }
    }

    #[test]
    fn the_runtime_prompt_offers_the_hosts_runtimes_of_the_agents_kind() {
        assert_eq!(
            switchable(&catalogue(), RuntimeKind::Claude, "opus-high", false),
            ["sonnet-low"]
        );
        assert_eq!(
            switchable(&catalogue(), RuntimeKind::Rho, "sol-low", false),
            ["sol-high"]
        );
    }

    #[test]
    fn a_stopped_agent_without_history_can_choose_another_kind() {
        assert_eq!(
            switchable(&catalogue(), RuntimeKind::Claude, "opus-high", true),
            ["sol-high", "sol-low", "sonnet-low"]
        );
    }
}
