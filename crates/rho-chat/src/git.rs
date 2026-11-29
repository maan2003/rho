//! A push or a fetch that waits for the user's word, in the thread of the
//! work that asks (`product/agents.md`, `flow Approve a push or a fetch`).
//!
//! When an agent pushes to `main` or `master`, or reaches a repository
//! through the user's ssh login, its host asks every window that holds the
//! login and waits for as long as it takes. The request shows at the top of
//! the thread the agent works in, and that thread waits as
//! `approve push · 4m`. `space a` approves; `space x` denies and sends what
//! the draft holds to the agent. Neither is a verdict the window keeps, so
//! `space u` takes neither back, and a reply in the thread answers neither.
//!
//! The requests are the host's: a window keeps only what each host has
//! said waits, and forgets a host's requests when its stream goes, as the
//! host asks again when it is back. A request shows once the window knows
//! the thread its agent works in; one from outside every agent has no
//! thread to show in, and is refused at once. Nothing here draws: every
//! window shows [`Waiting::text`] its own way.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use rho_agent_hosts::HostId;
use rho_agent_hosts::git::{
    GitAsk, GitChange, GitEvent, GitStreams, display_field, display_lines, ref_name,
};
use rho_agent_hosts::protocol::{GitDecision, GitPush, GitRefChange, MAX_PUSH_DIFF_BYTES};
use rho_agent_types::{AgentId, MessageId};
use rho_agents_client::map::AgentMap;

use crate::mailbox::Mailbox;
use crate::{HostChat, ThreadId};

/// What the user can say to a request, on the line below it.
pub const HINT: &str = "space a approves · space x denies (with draft reply) · space s snoozes";

/// Every request that waits for the user, by the id its host gave it.
/// Hosts draw ids at random, so one id names one request on every host and
/// across restarts.
pub struct GitAsks {
    pub streams: GitStreams,
    waiting: BTreeMap<u64, Waiting>,
}

/// A request that waits, and the host that asked.
pub struct Waiting {
    pub host: HostId,
    pub ask: GitAsk,
}

/// How loud an echo is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Something the user should know.
    Important,
    /// Something that did not work.
    Failed,
}

/// What a host said, as the window takes it.
#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
    /// What waits changed.
    Changed,
    /// Nothing waits differently; the echo line says this.
    Echo(String, Tone),
}

impl GitAsks {
    pub fn new(streams: GitStreams) -> Self {
        Self {
            streams,
            waiting: BTreeMap::new(),
        }
    }

    /// What a host, which the user calls `name`, said about its requests.
    pub fn heard(&mut self, GitEvent { host, change }: GitEvent, name: &str) -> Heard {
        match change {
            GitChange::Asked(ask) if ask.request.agent.is_none() => {
                let what = ask.what();
                let echo = match ask.answer(GitDecision::Deny) {
                    Ok(()) => format!(
                        "{name}: refused a {what} · it came from outside every agent's work, \
                         so no thread can show it"
                    ),
                    Err(_) => format!("{name}: not connected"),
                };
                Heard::Echo(echo, Tone::Important)
            }
            GitChange::Asked(ask) => {
                self.waiting.insert(ask.request_id, Waiting { host, ask });
                Heard::Changed
            }
            GitChange::Ended { request_id } => {
                if self
                    .waiting
                    .get(&request_id)
                    .is_some_and(|waiting| waiting.host == host)
                {
                    self.waiting.remove(&request_id);
                }
                Heard::Changed
            }
            GitChange::Lost => {
                self.forget_host(host);
                Heard::Changed
            }
            GitChange::Refused { reason, .. } => Heard::Echo(
                format!("{name}: refused an agent's git without asking · {reason}"),
                Tone::Important,
            ),
            GitChange::Failed { what, error } => {
                Heard::Echo(format!("{name}: {what} failed · {error}"), Tone::Failed)
            }
        }
    }

    pub fn forget_host(&mut self, host: HostId) {
        self.waiting.retain(|_, waiting| waiting.host != host);
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, &Waiting)> {
        self.waiting.iter().map(|(id, waiting)| (*id, waiting))
    }

    /// The requests that wait in `thread`, the oldest first: the one the
    /// thread's answers go to leads.
    pub fn waiting_in(
        &self,
        map: &AgentMap,
        mail: &Mailbox,
        thread: ThreadId,
    ) -> Vec<(u64, &Waiting)> {
        let mut waiting: Vec<_> = self
            .iter()
            .filter(|(_, waiting)| waiting_thread(map, mail, waiting) == Some(thread))
            .collect();
        waiting.sort_by_key(|(id, waiting)| (waiting.ask.requested_at_ms, *id));
        waiting
    }

    /// The user's word on a request, handed to its host; it no longer
    /// waits here. Says what the echo line reads, given what the user calls
    /// the host.
    pub fn answer(
        &mut self,
        request_id: u64,
        decision: GitDecision,
        host_name: impl FnOnce(HostId) -> String,
    ) -> String {
        let verb = match decision {
            GitDecision::Approve => "approved",
            GitDecision::Deny => "denied",
        };
        let Some(Waiting { host, ask }) = self.waiting.remove(&request_id) else {
            return format!("{verb}: it no longer waits");
        };
        let title = title(&ask);
        match ask.answer(decision) {
            Ok(()) => format!("{verb}: {title}"),
            Err(_) => format!(
                "{}: not connected · it asks again when it is back",
                host_name(host)
            ),
        }
    }
}

/// The thread the user meets `agent` in, in `chat`: the thread it works
/// in, or, for an agent another agent made and briefed in their own words,
/// the thread of the agent that made it (`parent`), and so on up. A push
/// never waits where the user is never dealt.
pub fn ask_thread(
    chat: &HostChat,
    mut agent: AgentId,
    parent: impl Fn(AgentId) -> Option<AgentId>,
) -> Option<MessageId> {
    let mut asked = BTreeSet::new();
    while asked.insert(agent) {
        if let Some(message) = chat.working_thread(agent) {
            return Some(message);
        }
        agent = parent(agent)?;
    }
    None
}

/// The thread `waiting` shows in, once the mail holds the thread its
/// agent is met in ([`ask_thread`]).
pub fn waiting_thread(map: &AgentMap, mail: &Mailbox, waiting: &Waiting) -> Option<ThreadId> {
    let host = map.host_endpoint(waiting.host)?;
    let chat = mail.chat(host)?;
    let agent = waiting.ask.request.agent?;
    let message = ask_thread(chat, agent, |agent| map.participant(host, agent)?.parent)?;
    Some(ThreadId { host, message })
}

/// What a request does, where, in short: `push branch main to
/// github.com/acme/repo`.
pub fn title(ask: &GitAsk) -> String {
    let repository = format!(
        "{}/{}",
        display_field(&ask.request.host),
        display_field(&ask.request.repository)
    );
    match ask.push() {
        Some(_) => format!("push {} to {repository}", ask.refs().join(", ")),
        None => format!("fetch from {repository}"),
    }
}

impl Waiting {
    /// When the agent's git asked, on the host's clock.
    pub fn since(&self) -> Timestamp {
        Timestamp::from_millisecond(self.ask.requested_at_ms as i64)
            .unwrap_or_else(|_| Timestamp::now())
    }

    /// What it asks to do, as the card says it: `approve push`.
    pub fn action(&self) -> &'static str {
        match self.ask.push() {
            Some(_) => "push",
            None => "fetch",
        }
    }

    /// The request as the thread shows it, one fact a line, `asker` being
    /// what the thread calls the agent that asks. The answers come before
    /// the diff, which can be long.
    pub fn text(&self, asker: &str, asked: &str) -> String {
        text(
            asker,
            &self.ask.destination(),
            self.ask.push(),
            self.action(),
            asked,
        )
    }
}

fn text(
    asker: &str,
    destination: &str,
    push: Option<&GitPush>,
    action: &str,
    asked: &str,
) -> String {
    // The thread's font is proportional, so nothing lines up in columns:
    // each item sits indented on its own line.
    let mut lines = vec![
        format!("{asker} asks to {action} with your ssh login"),
        format!("repository {destination}"),
    ];
    match push {
        Some(push) => push_lines(push, &mut lines),
        None => lines.push(
            "a fetch changes nothing there · Git names the refs it wants once you approve"
                .to_owned(),
        ),
    }
    lines.push(format!("asked {asked}"));
    lines.push(HINT.to_owned());
    if let Some(push) = push {
        diff_lines(push, &mut lines);
    }
    lines.join("\n")
}

/// Each ref it changes, as the agent's repository last saw the remote, and
/// the commits it carries.
fn push_lines(push: &GitPush, lines: &mut Vec<String>) {
    lines.push("changes, from where the agent's repository last saw them".to_owned());
    lines.extend(push.updates.iter().map(|update| {
        let name = ref_name(&update.reference);
        let change = match &update.change {
            GitRefChange::Create { new } => format!("new at {}", short(new)),
            GitRefChange::FastForward { old, new } => format!("{}..{}", short(old), short(new)),
            GitRefChange::Force { old, new, dropped } => {
                let dropped = match dropped {
                    Some(1) => "drops 1 commit".to_owned(),
                    Some(count) => format!("drops {count} commits"),
                    None => "drops commits the agent never fetched".to_owned(),
                };
                format!("FORCE-PUSH {}..{} · {dropped}", short(old), short(new))
            }
            GitRefChange::Delete { old: Some(old) } => format!("deleted, was {}", short(old)),
            GitRefChange::Delete { old: None } => "deleted".to_owned(),
        };
        format!("  {name}  {change}")
    }));
    lines.push(match push.commit_count {
        1 => "1 commit".to_owned(),
        count => format!("{count} commits"),
    });
    lines.extend(push.commits.iter().map(|commit| {
        let date = Timestamp::from_second(commit.authored_at).map_or_else(
            |_| "?".to_owned(),
            |at| {
                at.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%Y-%m-%d")
                    .to_string()
            },
        );
        format!(
            "  {} {} · {} · {date}",
            display_field(&commit.short_id),
            display_field(&commit.subject),
            display_field(&commit.author),
        )
    }));
    let unlisted = push.commit_count.saturating_sub(push.commits.len() as u64);
    if unlisted > 0 {
        lines.push(format!("  and {unlisted} more"));
    }
}

/// What each ref's update changes, stat first, then the patch.
fn diff_lines(push: &GitPush, lines: &mut Vec<String>) {
    for diff in &push.diffs {
        lines.push(String::new());
        lines.push(format!("diff of {}", ref_name(&diff.reference)));
        lines.extend(display_lines(&diff.text));
    }
    if push.diff_cut {
        lines.push(String::new());
        lines.push(format!(
            "the diff stops here: it is longer than {} KiB",
            MAX_PUSH_DIFF_BYTES / 1024
        ));
    }
}

/// An object id as the thread shows it.
fn short(object: &str) -> &str {
    &object[..object.len().min(8)]
}

#[cfg(test)]
mod tests {
    use rho_agent_hosts::protocol::{GitCommit, GitDiff, GitRefUpdate};

    use super::*;

    fn date(seconds: i64) -> String {
        Timestamp::from_second(seconds)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d")
            .to_string()
    }

    /// A push says who asks, each ref it changes with a force-push called
    /// out with what it drops, the commits it carries, and its diff, and
    /// says where that stops; the answers come before the diff. What the
    /// agent's repository wrote shows no control characters.
    #[test]
    fn a_push_shows_its_refs_commits_and_diff() {
        let (a, b, c) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        let commit = |short_id: &str, subject: &str, authored_at| GitCommit {
            short_id: short_id.to_owned(),
            author: "Ada Lovelace".to_owned(),
            authored_at,
            subject: subject.to_owned(),
        };
        let update = |reference: &str, change| GitRefUpdate {
            reference: reference.to_owned(),
            change,
        };
        let push = GitPush {
            updates: vec![
                update(
                    "refs/heads/main",
                    GitRefChange::FastForward {
                        old: a.clone(),
                        new: b.clone(),
                    },
                ),
                update(
                    "refs/heads/rewrite",
                    GitRefChange::Force {
                        old: c.clone(),
                        new: b.clone(),
                        dropped: Some(2),
                    },
                ),
                update(
                    "refs/heads/stale",
                    GitRefChange::Force {
                        old: c.clone(),
                        new: b.clone(),
                        dropped: None,
                    },
                ),
                update("refs/tags/v1", GitRefChange::Create { new: b.clone() }),
                update("refs/heads/gone", GitRefChange::Delete { old: Some(a) }),
            ],
            commits: vec![
                commit("bbbbbbb", "Test the clock", 1_764_000_180),
                commit("ddddddd", "Fix the \u{202e}clock", 1_700_000_000),
            ],
            commit_count: 7,
            diffs: vec![GitDiff {
                reference: "refs/heads/main".to_owned(),
                text: " clock.rs | 2 +-\n\n--- a/clock.rs\n+++ b/clock.rs\n-tick\n+\ttock\n"
                    .to_owned(),
            }],
            diff_cut: true,
        };
        let text = text(
            "eng-q9tz",
            "ssh://github.com:22/acme/repo",
            Some(&push),
            "push",
            "09:12",
        );
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [
                "eng-q9tz asks to push with your ssh login".to_owned(),
                "repository ssh://github.com:22/acme/repo".to_owned(),
                "changes, from where the agent's repository last saw them".to_owned(),
                "  branch main  aaaaaaaa..bbbbbbbb".to_owned(),
                "  branch rewrite  FORCE-PUSH cccccccc..bbbbbbbb · drops 2 commits".to_owned(),
                "  branch stale  FORCE-PUSH cccccccc..bbbbbbbb · drops commits the agent \
                 never fetched"
                    .to_owned(),
                "  tag v1  new at bbbbbbbb".to_owned(),
                "  branch gone  deleted, was aaaaaaaa".to_owned(),
                "7 commits".to_owned(),
                format!(
                    "  bbbbbbb Test the clock · Ada Lovelace · {}",
                    date(1_764_000_180)
                ),
                format!(
                    "  ddddddd Fix the \u{fffd}clock · Ada Lovelace · {}",
                    date(1_700_000_000)
                ),
                "  and 5 more".to_owned(),
                "asked 09:12".to_owned(),
                HINT.to_owned(),
                String::new(),
                "diff of branch main".to_owned(),
                " clock.rs | 2 +-".to_owned(),
                String::new(),
                "--- a/clock.rs".to_owned(),
                "+++ b/clock.rs".to_owned(),
                "-tick".to_owned(),
                "+    tock".to_owned(),
                String::new(),
                "the diff stops here: it is longer than 64 KiB".to_owned(),
            ]
        );
    }

    /// A fetch names the repository, and says that Git names the refs
    /// only after the approval.
    #[test]
    fn a_fetch_says_what_it_can() {
        let text = text(
            "eng-q9tz",
            "ssh://git.sr.ht:22/~alice/repo",
            None,
            "fetch",
            "09:12",
        );
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [
                "eng-q9tz asks to fetch with your ssh login",
                "repository ssh://git.sr.ht:22/~alice/repo",
                "a fetch changes nothing there · Git names the refs it wants once you approve",
                "asked 09:12",
                HINT,
            ]
        );
    }
}
