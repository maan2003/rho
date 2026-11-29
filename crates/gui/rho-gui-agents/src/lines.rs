//! A transcript as the screen shows it: each block of the merged view a
//! step, in the words every transcript uses ([`rho_agents_client::steps`]).
//! Blocks that show nothing (reasoning, a response's end) are no step,
//! and nothing the work was given is shortened.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rho_agent_types::{AgentId, ChatSeq, MessageId};
use rho_agents_client::state::{UiBlock, UiTool, UiToolStatus};
use rho_agents_client::steps::{self, ToolVerb};

/// What kind of step it is, which is how it looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The user's words, as typed, under no heading.
    You,
    /// A message the agent was handed, under who wrote it and when.
    Mail,
    /// What the agent said.
    Said,
    /// What an agent is still writing, under who.
    Writing,
    /// Whose work follows, in a workset of several agents.
    Agent,
    /// A call: its heading, how it went, how long it ran, and its output.
    Call {
        verb: ToolVerb,
        status: UiToolStatus,
        took: String,
    },
    Notice,
    Failure,
    /// The point where the agent wrote a message.
    Wrote,
    /// What the agent says it is doing.
    Status,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// Its block in the merged view.
    pub block: usize,
    pub kind: Kind,
    /// The line above the words: who, or the call.
    pub head: Arc<str>,
    pub body: Body,
}

/// A step's words. A call's are read off its output only when the step
/// is drawn: most of a long transcript's calls never are.
#[derive(Clone, Debug)]
pub enum Body {
    Text(Arc<str>),
    Call {
        tool: Arc<UiBlock>,
        /// What it ran, as its heading read it.
        source: Arc<str>,
    },
}

impl Body {
    fn text(text: impl Into<Arc<str>>) -> Self {
        Self::Text(text.into())
    }

    /// The words, as drawn.
    pub fn words(&self) -> Cow<'_, str> {
        match self {
            Self::Text(text) => Cow::Borrowed(text),
            Self::Call { tool, source } => match &**tool {
                UiBlock::Tool(tool) => {
                    Cow::Owned(steps::tool_detail(tool, source).unwrap_or_default())
                }
                _ => Cow::Borrowed(""),
            },
        }
    }
}

/// A call's words are the same while its block is.
impl PartialEq for Body {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Call { tool: a, .. }, Self::Call { tool: b, .. }) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for Body {}

impl Step {
    /// A step that went wrong, which `]e` and `[e` move between.
    pub fn is_error(&self) -> bool {
        matches!(
            self.kind,
            Kind::Failure
                | Kind::Call {
                    status: UiToolStatus::Error,
                    ..
                }
        )
    }
}

/// What the steps need from the directory and the mail.
pub trait Captions {
    /// An agent as its work's heading names it.
    fn agent(&self, agent: AgentId) -> String;
    /// `you · 12:22` for a message handed over.
    fn delivery(&self, message: MessageId) -> Option<String>;
    /// `wrote to you: "…"` for a write.
    fn write(&self, message: MessageId, version: Option<ChatSeq>) -> Option<String>;
}

/// The steps of `blocks`, at `now_ms` for what still runs.
#[cfg(test)]
pub fn steps(blocks: &[Arc<UiBlock>], now_ms: u64, captions: &impl Captions) -> Vec<Step> {
    Read::default()
        .steps(blocks, now_ms, captions, Duration::MAX)
        .0
}

/// The steps of the blocks read before, by the block: a block keeps its
/// `Arc` while it is unchanged, so a transcript read again as it grows,
/// or as a call's time counts up, reads only what is new.
#[derive(Default)]
pub struct Read {
    /// The blocks read last time, in order, with their steps.
    kept: Vec<(Arc<UiBlock>, Option<Step>)>,
}

impl Read {
    /// The steps of `blocks`, at `now_ms` for what still runs, and whether
    /// any are left to read. Only the blocks read last time are kept for
    /// the next.
    ///
    /// A block not read before is read only while `budget` lasts, newest
    /// first: a transcript opened, or shown again after it missed many
    /// blocks, shows its newest steps at once and the rest as they are
    /// read, a pass at a time.
    pub fn steps(
        &mut self,
        blocks: &[Arc<UiBlock>],
        now_ms: u64,
        captions: &impl Captions,
        budget: Duration,
    ) -> (Vec<Step>, bool) {
        let started = std::time::Instant::now();
        let mut was = std::mem::take(&mut self.kept);
        // Blocks most often stay where they were; a rewind or a merge
        // moves them, and then they are found by their address.
        let mut moved: Option<HashMap<*const UiBlock, usize>> = None;
        let mut steps = Vec::with_capacity(blocks.len());
        let mut more = false;
        // At least one a pass, however short the budget.
        let mut read_new = 0;
        for (at, value) in blocks.iter().enumerate().rev() {
            let read = if !lasting(value) {
                // Words from the directory or the mail, or a running
                // call's time, are read each time.
                step(at, value, now_ms, captions)
            } else {
                let found = match was.get(at) {
                    Some((block, _)) if Arc::ptr_eq(block, value) => Some(at),
                    _ => moved
                        .get_or_insert_with(|| {
                            was.iter()
                                .enumerate()
                                .map(|(at, (block, _))| (Arc::as_ptr(block), at))
                                .collect()
                        })
                        .get(&Arc::as_ptr(value))
                        .copied(),
                };
                match found {
                    Some(found) => was[found].1.take().map(|step| Step { block: at, ..step }),
                    None if read_new == 0 || started.elapsed() < budget => {
                        read_new += 1;
                        step(at, value, now_ms, captions)
                    }
                    None => {
                        more = true;
                        continue;
                    }
                }
            };
            if let Some(read) = &read {
                steps.push(read.clone());
            }
            self.kept.push((value.clone(), read));
        }
        steps.reverse();
        self.kept.reverse();
        (steps, more)
    }
}

/// Whether a block's step is the same however long after it is read.
fn lasting(block: &UiBlock) -> bool {
    match block {
        UiBlock::Delivered { .. }
        | UiBlock::MessageDraft { .. }
        | UiBlock::AgentHeading { .. }
        | UiBlock::MailWritten { .. } => false,
        UiBlock::Tool(tool) => tool.status != UiToolStatus::Running,
        _ => true,
    }
}

fn step(block: usize, value: &Arc<UiBlock>, now_ms: u64, captions: &impl Captions) -> Option<Step> {
    let step = |kind, head: String, body: Body| {
        Some(Step {
            block,
            kind,
            head: head.into(),
            body,
        })
    };
    let nonempty = |text: &str| (!text.is_empty()).then_some(());
    match &**value {
        UiBlock::Reasoning { .. } | UiBlock::Responded => None,
        UiBlock::UserMessage { text } => {
            nonempty(text)?;
            step(Kind::You, String::new(), Body::text(text.as_str()))
        }
        UiBlock::Delivered { message, text } => {
            nonempty(text)?;
            let (fallback, body) = steps::delivered_mail(text);
            let head = captions
                .delivery(*message)
                .or_else(|| fallback.map(str::to_owned))
                .unwrap_or_default();
            step(Kind::Mail, head, Body::text(body))
        }
        UiBlock::AssistantMessage { text, .. } => {
            nonempty(text)?;
            step(Kind::Said, String::new(), Body::text(text.trim_end()))
        }
        UiBlock::MessageDraft { from, text } => {
            nonempty(text)?;
            step(
                Kind::Writing,
                format!("{} · writing…", captions.agent(*from)),
                Body::text(text.trim_end()),
            )
        }
        UiBlock::AgentHeading { agent } => {
            step(Kind::Agent, captions.agent(*agent), Body::text(""))
        }
        UiBlock::Tool(tool) => {
            let (source, verb) = steps::tool_label(&tool.name, &tool.arguments, tool.format);
            let head = steps::tool_heading(tool, &source);
            let took = took(tool, now_ms);
            let body = Body::Call {
                tool: value.clone(),
                source: source.into(),
            };
            step(
                Kind::Call {
                    verb,
                    status: tool.status,
                    took,
                },
                head,
                body,
            )
        }
        UiBlock::Notice { text, times } => {
            nonempty(text)?;
            let mut text = text.trim_end_matches('\n').to_owned();
            if *times > 1 {
                text.push_str(&format!(" ×{times}"));
            }
            step(Kind::Notice, String::new(), Body::text(text))
        }
        UiBlock::Failure {
            kind,
            text,
            times,
            since,
            ..
        } => step(
            Kind::Failure,
            String::new(),
            Body::text(steps::failure_summary(
                kind,
                text,
                *times,
                &crate::clock(*since),
            )),
        ),
        UiBlock::MailWritten { message, version } => step(
            Kind::Wrote,
            String::new(),
            Body::text(
                captions
                    .write(*message, *version)
                    .unwrap_or_else(|| "wrote a message".to_owned()),
            ),
        ),
        UiBlock::Status { text } => {
            nonempty(text)?;
            step(Kind::Status, String::new(), Body::text(text.as_str()))
        }
    }
}

/// Where a point on block `at` of `old` belongs once the blocks are
/// `new`: where that block moved, or, when a rewind took it away, the
/// nearest block before it that survived and is a step (`shows`). A block
/// keeps its `Arc` through a rewind, so that is how it is known. `None`
/// keeps the point where it is: its block is still there, or was only
/// replaced in place, as a block still being written is.
pub fn moved_point(
    old: &[Arc<UiBlock>],
    new: &[Arc<UiBlock>],
    at: usize,
    shows: impl Fn(usize) -> bool,
) -> Option<usize> {
    let block = old.get(at)?;
    if new.get(at).is_some_and(|now| Arc::ptr_eq(now, block)) {
        return None;
    }
    let found = |block: &Arc<UiBlock>| new.iter().position(|now| Arc::ptr_eq(now, block));
    if let Some(moved) = found(block) {
        return Some(moved);
    }
    let unchanged_before = at < new.len()
        && old[..at]
            .iter()
            .zip(&new[..at])
            .all(|(was, now)| Arc::ptr_eq(was, now));
    if unchanged_before {
        return None;
    }
    old[..at]
        .iter()
        .rev()
        .filter_map(found)
        .find(|&survivor| shows(survivor))
}

/// How long a call took, after its status: the phases of a call the
/// runtime timed (`args 1s response 2s`, the running one counting up),
/// else its whole run.
fn took(tool: &UiTool, now_ms: u64) -> String {
    let running = |since: u64| {
        steps::format_running_duration(since, now_ms)
            .trim()
            .to_owned()
    };
    let Some(first) = tool.timing.first_block_at else {
        return match (tool.status, tool.started_at) {
            (UiToolStatus::Running, Some(at)) => running(at.0),
            (UiToolStatus::Running, None) => String::new(),
            _ => steps::tool_duration_at(tool, now_ms)
                .map(steps::format_tool_duration)
                .unwrap_or_default(),
        };
    };
    let timing = tool.timing;
    let phases = [
        ("args", Some(first), timing.arguments_finished_at),
        (
            "response",
            timing.arguments_finished_at,
            timing.response_finished_at,
        ),
        ("wait", timing.response_finished_at, timing.boundary_at),
        ("handoff", timing.boundary_at, timing.handed_off_at),
    ];
    let mut words = Vec::new();
    for (label, start, end) in phases {
        let Some(start) = start else { continue };
        match end {
            Some(end) => words.push(format!(
                "{label} {}",
                steps::format_tool_duration(Duration::from_millis(end.0.saturating_sub(start.0)))
            )),
            None if timing.handed_off_at.is_none() && tool.status == UiToolStatus::Running => {
                words.push(
                    format!("{label} {}", running(start.0))
                        .trim_end()
                        .to_owned(),
                );
                break;
            }
            None => {}
        }
    }
    words.join(" ")
}

/// The step at or after `block`, for a landing on a block that shows
/// nothing itself.
pub fn at_block(steps: &[Step], block: usize) -> Option<usize> {
    steps
        .iter()
        .position(|step| step.block >= block)
        .or_else(|| steps.len().checked_sub(1))
}

/// The next (or, `back`, the previous) step from `from` that `wanted`.
pub fn seek(
    steps: &[Step],
    from: usize,
    back: bool,
    wanted: impl Fn(&Step) -> bool,
) -> Option<usize> {
    if back {
        (0..from.min(steps.len()))
            .rev()
            .find(|at| wanted(&steps[*at]))
    } else {
        (from + 1..steps.len()).find(|at| wanted(&steps[*at]))
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::UnixMs;
    use rho_agents_client::protocol::transcript::ArgumentsFormat;
    use rho_agents_client::state::{FailureKind, UiTool};

    use super::*;

    struct Fixed;

    impl Captions for Fixed {
        fn agent(&self, agent: AgentId) -> String {
            format!("agent {}", agent.encoded())
        }
        fn delivery(&self, message: MessageId) -> Option<String> {
            (message.0.0 == 7).then(|| "you · 12:22".to_owned())
        }
        fn write(&self, message: MessageId, _: Option<ChatSeq>) -> Option<String> {
            (message.0.0 == 9).then(|| "wrote to you: \"done\"".to_owned())
        }
    }

    fn tool(status: UiToolStatus, started: u64, finished: Option<u64>) -> UiTool {
        UiTool {
            id: "1".into(),
            name: "shell_command".into(),
            arguments: "cargo test".into(),
            format: ArgumentsFormat::Text,
            preview: None,
            status,
            output: Some("ok\nfailed: clock".into()),
            error: None,
            started_at: Some(UnixMs(started)),
            finished_at: finished.map(UnixMs),
            timing: Default::default(),
        }
    }

    fn blocks(values: Vec<UiBlock>) -> Vec<Arc<UiBlock>> {
        values.into_iter().map(Arc::new).collect()
    }

    /// What shows nothing is no step, but every step keeps its block, so
    /// a landing on a block finds its step; mail is headed by who wrote it
    /// and keeps its words whole.
    #[test]
    fn steps_keep_their_blocks_and_skip_what_shows_nothing() {
        let long = "line\n".repeat(40);
        let shown = steps(
            &blocks(vec![
                UiBlock::Reasoning { text: "hm".into() },
                UiBlock::Delivered {
                    message: MessageId(ChatSeq(7)),
                    text: long.clone(),
                },
                UiBlock::Responded,
                UiBlock::AssistantMessage {
                    text: "Looking.\n".into(),
                    phase: None,
                },
                UiBlock::MailWritten {
                    message: MessageId(ChatSeq(9)),
                    version: None,
                },
                UiBlock::MailWritten {
                    message: MessageId(ChatSeq(10)),
                    version: None,
                },
            ]),
            0,
            &Fixed,
        );
        let at: Vec<_> = shown.iter().map(|step| step.block).collect();
        assert_eq!(at, [1, 3, 4, 5]);
        assert_eq!(&*shown[0].head, "you · 12:22");
        assert_eq!(shown[0].body.words(), long, "nothing is shortened");
        assert_eq!(shown[1].body.words(), "Looking.");
        assert_eq!(shown[2].body.words(), "wrote to you: \"done\"");
        assert_eq!(
            shown[3].body.words(),
            "wrote a message",
            "a write mail does not know"
        );
        assert_eq!(at_block(&shown, 2), Some(1), "lands on the next step");
        assert_eq!(at_block(&shown, 0), Some(0));
        assert_eq!(at_block(&shown, 99), Some(3), "past the end, the last");
        assert_eq!(at_block(&[], 0), None);
    }

    /// A call reads as it ran, with how it went and how long it took; a
    /// running one counts from its start; its output is kept whole under
    /// it. A failed call and a failure are errors, nothing else is.
    #[test]
    fn calls_say_how_they_went_and_errors_are_found_both_ways() {
        let shown = steps(
            &blocks(vec![
                UiBlock::Tool(tool(UiToolStatus::Success, 1_000, Some(4_000))),
                UiBlock::Tool(tool(UiToolStatus::Error, 5_000, Some(5_200))),
                UiBlock::Notice {
                    text: "retrying".into(),
                    times: 3,
                },
                UiBlock::Failure {
                    kind: FailureKind::Stopped,
                    text: "bad request".into(),
                    times: 1,
                    since: UnixMs(0),
                    at: UnixMs(0),
                },
                UiBlock::Tool(tool(UiToolStatus::Running, 10_000, None)),
            ]),
            72_000,
            &Fixed,
        );
        assert_eq!(&*shown[0].head, "$ cargo test");
        assert_eq!(
            shown[0].kind,
            Kind::Call {
                verb: ToolVerb::Shell,
                status: UiToolStatus::Success,
                took: "3s".into()
            }
        );
        assert_eq!(shown[0].body.words(), "  ok\n  failed: clock");
        assert!(matches!(&shown[1].kind, Kind::Call { took, .. } if took == "200ms"));
        assert!(matches!(&shown[4].kind, Kind::Call { took, .. } if took == "1m2s"));
        assert_eq!(shown[2].body.words(), "retrying ×3");
        assert!(
            shown[3]
                .body
                .words()
                .starts_with("failed: bad request · since ")
        );
        let errors: Vec<_> = shown.iter().map(Step::is_error).collect();
        assert_eq!(errors, [false, true, false, true, false]);
        assert_eq!(seek(&shown, 0, false, Step::is_error), Some(1));
        assert_eq!(seek(&shown, 1, false, Step::is_error), Some(3));
        assert_eq!(
            seek(&shown, 3, false, Step::is_error),
            None,
            "none after the last"
        );
        assert_eq!(seek(&shown, 3, true, Step::is_error), Some(1));
        assert_eq!(seek(&shown, 1, true, Step::is_error), None);
    }

    /// Read again, a transcript keeps the steps of its unchanged blocks
    /// where they now stand, reads a block replaced in place anew, and
    /// counts a running call's time on.
    #[test]
    fn a_transcript_read_again_reads_what_changed() {
        let said = Arc::new(UiBlock::AssistantMessage {
            text: "one".into(),
            phase: None,
        });
        let done = Arc::new(UiBlock::Tool(tool(UiToolStatus::Success, 0, Some(1_000))));
        let running = Arc::new(UiBlock::Tool(tool(UiToolStatus::Running, 0, None)));
        let mut read = Read::default();
        let (first, _) = read.steps(
            &[said.clone(), done.clone(), running.clone()],
            2_000,
            &Fixed,
            Duration::MAX,
        );
        assert_eq!(first[0].body.words(), "one");
        assert!(matches!(&first[2].kind, Kind::Call { took, .. } if took == "2s"));

        let mut replaced = tool(UiToolStatus::Success, 0, Some(1_000));
        replaced.output = Some("changed".into());
        let (again, more) = read.steps(
            &[
                Arc::new(UiBlock::UserMessage { text: "new".into() }),
                said.clone(),
                Arc::new(UiBlock::Tool(replaced)),
                running.clone(),
            ],
            5_000,
            &Fixed,
            Duration::MAX,
        );
        assert!(!more);
        assert_eq!(again[1].block, 1, "a kept step is where its block now is");
        assert_eq!(again[1].body.words(), "one");
        assert_eq!(
            again[2].body.words(),
            "  changed",
            "a replaced block is read anew"
        );
        assert!(matches!(&again[3].kind, Kind::Call { took, .. } if took == "5s"));
    }

    /// With no time to spare, a pass still reads one block it has not
    /// read, the newest, and says more are left; what it read is kept, so
    /// the next pass reads the one before, until all are read.
    #[test]
    fn a_short_budget_reads_the_newest_first_a_pass_at_a_time() {
        let said = |text: &str| {
            Arc::new(UiBlock::AssistantMessage {
                text: text.into(),
                phase: None,
            })
        };
        let blocks = [said("old"), said("middle"), said("new")];
        let mut read = Read::default();
        let words = |steps: &[Step]| -> Vec<String> {
            steps
                .iter()
                .map(|step| step.body.words().into_owned())
                .collect()
        };
        let (steps, more) = read.steps(&blocks, 0, &Fixed, Duration::ZERO);
        assert_eq!((words(&steps), more), (vec!["new".to_owned()], true));
        assert_eq!(steps[0].block, 2);
        let (steps, more) = read.steps(&blocks, 0, &Fixed, Duration::ZERO);
        assert_eq!(words(&steps), ["middle", "new"]);
        assert!(more);
        let (steps, more) = read.steps(&blocks, 0, &Fixed, Duration::ZERO);
        assert_eq!(words(&steps), ["old", "middle", "new"]);
        assert!(!more, "all read");
    }

    /// A call the runtime timed reads in its phases, not its whole run;
    /// one still running counts up its open phase from that phase's start.
    #[test]
    fn a_timed_call_reads_in_phases() {
        let mut done = tool(UiToolStatus::Success, 0, Some(999_999));
        done.timing = rho_agent_types::ExecTiming {
            first_block_at: Some(UnixMs(100)),
            arguments_finished_at: Some(UnixMs(2_100)),
            response_finished_at: Some(UnixMs(2_600)),
            boundary_at: Some(UnixMs(5_600)),
            handed_off_at: Some(UnixMs(5_620)),
        };
        assert_eq!(
            took(&done, 999_999),
            "args 2s response 500ms wait 3s handoff 20ms"
        );
        let mut running = tool(UiToolStatus::Running, 0, None);
        running.timing = rho_agent_types::ExecTiming {
            first_block_at: Some(UnixMs(1_000)),
            arguments_finished_at: Some(UnixMs(3_000)),
            ..Default::default()
        };
        assert_eq!(took(&running, 8_000), "args 2s response 5s");
        assert_eq!(
            took(&running, 3_400),
            "args 2s response",
            "under a second, no count yet"
        );
    }

    /// An agent still writing shows its words under its name.
    #[test]
    fn a_draft_shows_its_words_under_who_writes_them() {
        let writer = AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(0)).unwrap();
        let shown = steps(
            &blocks(vec![UiBlock::MessageDraft {
                from: writer,
                text: "Hello\n".into(),
            }]),
            0,
            &Fixed,
        );
        assert_eq!(shown[0].kind, Kind::Writing);
        assert_eq!(
            &*shown[0].head,
            format!("agent {} · writing…", writer.encoded())
        );
        assert_eq!(shown[0].body.words(), "Hello");
    }

    /// A rewind keeps the point on the step it was on, wherever that step
    /// now is, or on the nearest one before it that survived; a block
    /// replaced where it stands keeps the point.
    #[test]
    fn a_rewind_keeps_the_point_on_the_surviving_step_not_the_old_index() {
        let row = |text: &str| Arc::new(UiBlock::UserMessage { text: text.into() });
        let old = [
            row("origin"),
            row("removed"),
            row("delivered"),
            row("removed"),
        ];
        let new = [old[0].clone(), old[2].clone()];
        let every = |_| true;
        assert_eq!(moved_point(&old, &new, 2, every), Some(1), "it moved up");
        assert_eq!(
            moved_point(&old, &new, 3, every),
            Some(1),
            "gone: the nearest survivor before it"
        );
        assert_eq!(moved_point(&old, &new, 0, every), None, "it stays");
        assert_eq!(
            moved_point(&old, &new, 1, |at| at != 0),
            None,
            "no survivor before it is a step"
        );

        let streamed = [old[0].clone(), old[1].clone(), row("delivered, longer")];
        assert_eq!(
            moved_point(&old[..3], &streamed, 2, every),
            None,
            "replaced in place: the point stays"
        );
    }
}
