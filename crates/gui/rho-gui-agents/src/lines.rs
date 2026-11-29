//! A transcript as the screen shows it: each block of the merged view a
//! step, in the words every transcript uses ([`rho_agents_client::steps`]).
//! Blocks that show nothing (reasoning, a response's end) are no step,
//! and nothing the work was given is shortened.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::{Index, Range};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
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
    /// Which of its block's steps it is: a call's long output is a step
    /// for each [`part`] of it, so only the parts near the view are laid
    /// out.
    pub part: usize,
    /// The line above the words: who, or the call. A call's later parts
    /// have none.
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
    /// A part of a long call's words: those of its output in `range`.
    Part {
        tool: Arc<UiBlock>,
        source: Arc<str>,
        range: Range<usize>,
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
            Self::Part {
                tool,
                source,
                range,
            } => match &**tool {
                UiBlock::Tool(tool) => Cow::Owned(
                    steps::tool_detail_part(tool, source, range.clone()).unwrap_or_default(),
                ),
                _ => Cow::Borrowed(""),
            },
        }
    }
}

/// A call's words, and a part's, are the same while its block is.
impl PartialEq for Body {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Call { tool: a, .. }, Self::Call { tool: b, .. }) => Arc::ptr_eq(a, b),
            (
                Self::Part {
                    tool: a, range: at, ..
                },
                Self::Part {
                    tool: b, range: bt, ..
                },
            ) => Arc::ptr_eq(a, b) && at == bt,
            _ => false,
        }
    }
}

impl Eq for Body {}

impl Step {
    /// A step that went wrong, which `]e` and `[e` move between: a
    /// call's first part only.
    pub fn is_error(&self) -> bool {
        self.part == 0
            && matches!(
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
pub fn steps(blocks: &[Arc<UiBlock>], now_ms: u64, captions: &impl Captions) -> Steps {
    Read::default()
        .steps(blocks, now_ms, captions, 0, Duration::MAX)
        .0
}

/// How many blocks' steps are drawn as one: a step that comes or changes
/// draws its run again, not every step.
pub const RUN: usize = 32;

/// How many runs were drawn anew, in every transcript.
static DRAWN: AtomicU64 = AtomicU64::new(0);

/// The steps of [`RUN`] blocks, drawn as one.
#[derive(Clone, Debug, PartialEq)]
pub struct StepsRun {
    /// Its blocks' first, over [`RUN`].
    pub key: usize,
    pub steps: Rc<[Step]>,
    /// Which drawing of a run it is: each run drawn anew, in any
    /// transcript, has the next ([`DRAWN`]), so its steps' words are the
    /// same while it is.
    drawn: u64,
    /// How its steps are laid out, by where they are in the run.
    pieces: Rc<[(Range<usize>, usize)]>,
}

/// Steps laid out as one: a long call's part alone, or the steps of a
/// run between such parts.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    /// Its run.
    pub run: usize,
    /// Its steps, by where they are in the run.
    pub steps: Range<usize>,
    /// About how many rows it takes, until it is drawn and measured.
    pub rows: usize,
}

/// A transcript's steps, in runs: a run whose blocks did not change is
/// the run read before, so a pass costs what changed, not every step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Steps {
    runs: Vec<StepsRun>,
    /// Where each run's first step is among all of them, and how many
    /// there are last.
    starts: Vec<usize>,
    pieces: Vec<Piece>,
}

impl Steps {
    fn new(runs: Vec<StepsRun>) -> Self {
        let mut starts = Vec::with_capacity(runs.len() + 1);
        let mut pieces = Vec::with_capacity(runs.len());
        let mut at = 0;
        for (run, drawn) in runs.iter().enumerate() {
            starts.push(at);
            at += drawn.steps.len();
            pieces.extend(drawn.pieces.iter().map(|(steps, rows)| Piece {
                run,
                steps: steps.clone(),
                rows: *rows,
            }));
        }
        starts.push(at);
        Self {
            runs,
            starts,
            pieces,
        }
    }

    pub fn runs(&self) -> &[StepsRun] {
        &self.runs
    }

    /// What is laid out as one, in order.
    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }

    /// The piece step `at` is in.
    pub fn piece_of(&self, at: usize) -> Option<usize> {
        (at < self.len()).then(|| {
            self.pieces
                .partition_point(|piece| self.starts[piece.run] + piece.steps.start <= at)
                - 1
        })
    }

    /// Where a piece's first step is among all of them.
    pub fn piece_start(&self, piece: &Piece) -> usize {
        self.starts[piece.run] + piece.steps.start
    }

    pub fn len(&self) -> usize {
        self.starts.last().copied().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The run step `at` is in.
    pub fn run_of(&self, at: usize) -> Option<usize> {
        (at < self.len()).then(|| self.starts.partition_point(|start| *start <= at) - 1)
    }

    /// A stamp of step `at`'s words: another step has it only if their
    /// words are the same, and a step drawn anew has another.
    pub fn stamp(&self, at: usize) -> Option<u64> {
        let run = self.run_of(at)?;
        let mut stamp = DefaultHasher::new();
        (self.runs[run].drawn, at - self.starts[run]).hash(&mut stamp);
        Some(stamp.finish())
    }

    pub fn get(&self, at: usize) -> Option<&Step> {
        let run = self.run_of(at)?;
        self.runs[run].steps.get(at - self.starts[run])
    }

    pub fn last(&self) -> Option<&Step> {
        self.runs.last()?.steps.last()
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Step> {
        self.runs.iter().flat_map(|run| run.steps.iter())
    }

    /// The step of `block`'s `part`, by a search: steps are in block
    /// order, and a block's in part order.
    pub fn of_part(&self, block: usize, part: usize) -> Option<usize> {
        let run = self
            .runs
            .binary_search_by_key(&(block / RUN), |run| run.key)
            .ok()?;
        let within = self.runs[run]
            .steps
            .binary_search_by_key(&(block, part), |step| (step.block, step.part))
            .ok()?;
        Some(self.starts[run] + within)
    }
}

impl Index<usize> for Steps {
    type Output = Step;

    fn index(&self, at: usize) -> &Step {
        self.get(at).expect("a step within the transcript")
    }
}

/// About how many rows a step takes: the rows each line of its head and
/// its words wraps to, and one for the space around a turn. A call's words
/// are counted off its output, not made.
fn rows(step: &Step) -> usize {
    let lines = |text: &str| {
        text.trim_end()
            .lines()
            .map(|line| line.len().div_ceil(COLUMNS).max(1))
            .sum()
    };
    let body = match &step.body {
        Body::Text(text) => lines(text),
        Body::Call { tool, .. } => match &**tool {
            UiBlock::Tool(tool) => steps::tool_output(tool).map_or(0, lines),
            _ => 0,
        },
        Body::Part { tool, range, .. } => match &**tool {
            UiBlock::Tool(tool) => {
                steps::tool_output(tool).map_or(0, |output| lines(&output[range.clone()]))
            }
            _ => 0,
        },
    };
    lines(&step.head) + body + usize::from(step.part == 0)
}

/// How many letters a row of the column holds at most (`128ch`).
const COLUMNS: usize = 128;

/// How a run's steps are laid out, with about how many rows each piece
/// takes: as many steps as fit in [`PART_LINES`] rows as one, so a piece
/// lays out about as much as a long call's part does. A step longer than
/// that, such as a long message, is a piece alone.
fn pieces(steps: &[Step]) -> Rc<[(Range<usize>, usize)]> {
    let mut pieces = Vec::new();
    let mut from = 0;
    let mut rows_from = 0;
    for (at, step) in steps.iter().enumerate() {
        let rows = rows(step);
        if from < at && rows_from + rows > PART_LINES {
            pieces.push((from..at, rows_from));
            from = at;
            rows_from = 0;
        }
        rows_from += rows;
    }
    if from < steps.len() {
        pieces.push((from..steps.len(), rows_from));
    }
    pieces.into()
}

/// A call's output longer than this is laid out in parts of about this
/// much, or of [`PART_LINES`] lines, so only those near the view are.
pub const PART_BYTES: usize = 8 * 1024;
pub const PART_LINES: usize = 200;

/// Where `words` are cut into parts: at a line's end, but a line longer
/// than [`PART_BYTES`] is cut at a letter's edge. The newline a part ends
/// at is in neither part.
fn parts(words: &str) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    // The part being made: where it starts, and how many lines it has.
    let mut part: Option<(usize, usize)> = None;
    let mut start = 0;
    for line in words.split('\n') {
        let end = start + line.len();
        if line.len() > PART_BYTES {
            parts.extend(part.take().map(|(from, _)| from..start - 1));
            let mut cut = start;
            while cut < end {
                let mut next = (cut + PART_BYTES).min(end);
                while !words.is_char_boundary(next) {
                    next -= 1;
                }
                parts.push(cut..next);
                cut = next;
            }
        } else {
            part = match part {
                Some((from, lines)) if end - from <= PART_BYTES && lines < PART_LINES => {
                    Some((from, lines + 1))
                }
                Some((from, _)) => {
                    parts.push(from..start - 1);
                    Some((start, 1))
                }
                None => Some((start, 1)),
            };
        }
        start = end + 1;
    }
    parts.extend(part.map(|(from, _)| from..words.len()));
    parts
}

/// The steps of the blocks read before, by the block: a block keeps its
/// `Arc` while it is unchanged, so a transcript read again as it grows,
/// or as a call's time counts up, reads only what is new.
#[derive(Default)]
pub struct Read {
    /// The blocks read last time, in order, with their steps.
    kept: Vec<(Arc<UiBlock>, Vec<Step>)>,
    /// The runs read last time.
    runs: Vec<StepsRun>,
    /// What the captions were read at last time: a step captioned from
    /// the directory or the mail is read again when it moves on.
    captioned: Option<u64>,
}

impl Read {
    /// The steps of `blocks`, at `now_ms` for what still runs, and whether
    /// any are left to read. Only the blocks read last time are kept for
    /// the next. `captioned` moves on when the directory or the mail
    /// changes, which the captions read.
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
        captioned: u64,
        budget: Duration,
    ) -> (Steps, bool) {
        let recaption = self.captioned.replace(captioned) != Some(captioned);
        // The runs whose steps are not those read last time.
        let mut changed = vec![false; blocks.len().div_ceil(RUN)];
        let read = Reading {
            blocks,
            now_ms,
            captions,
            recaption,
            budget,
            started: std::time::Instant::now(),
        };
        let more = match self.replaced(blocks) {
            Some(replaced) => self.read_in_place(&read, &replaced, &mut changed),
            None => self.read_moved(&read, &mut changed),
        };
        self.draw(&changed);
        (Steps::new(self.runs.clone()), more)
    }

    /// The places whose block is not the one read there last time, when
    /// they are few: a block written into, as a reply as it streams. Many
    /// mean blocks moved, as a rewind or a merge moves them.
    fn replaced(&self, blocks: &[Arc<UiBlock>]) -> Option<Vec<usize>> {
        let mut replaced = Vec::new();
        for (at, ((kept, _), block)) in self.kept.iter().zip(blocks).enumerate() {
            if !Arc::ptr_eq(kept, block) {
                replaced.push(at);
                if replaced.len() > IN_PLACE {
                    return None;
                }
            }
        }
        Some(replaced)
    }

    /// Reads the blocks `replaced` in their places, those read every time,
    /// and the blocks after those read last time, leaving the rest as they
    /// are: a pass costs what changed. Answers whether any are left.
    fn read_in_place(
        &mut self,
        read: &Reading<'_, impl Captions>,
        replaced: &[usize],
        changed: &mut [bool],
    ) -> bool {
        let blocks = read.blocks;
        let old = self.kept.len();
        if blocks.len() != old {
            self.kept.truncate(blocks.len());
            // Blocks taken off the end leave the last run short of them.
            if let Some(last) = changed.last_mut() {
                *last = true;
            }
        }
        for (at, value) in blocks.iter().enumerate().take(old) {
            if read.again(value) && !replaced.contains(&at) {
                // Read again, its run is drawn again only if its step moved
                // on: most captions are as they were.
                let steps = read.step(at, value);
                if steps != self.kept[at].1 {
                    self.kept[at].1 = steps;
                    changed[at / RUN] = true;
                }
            }
        }
        // The blocks not read before, newest first, while the budget lasts.
        let mut more = false;
        let mut read_new = 0;
        let mut read_or_not = |at: usize, value: &Arc<UiBlock>| {
            if read.again(value) || read_new == 0 || read.started.elapsed() < read.budget {
                read_new += 1;
                (value.clone(), read.step(at, value))
            } else {
                more = true;
                (unread(), Vec::new())
            }
        };
        let mut added = Vec::with_capacity(blocks.len().saturating_sub(old));
        for (at, value) in blocks.iter().enumerate().skip(old).rev() {
            changed[at / RUN] = true;
            added.push(read_or_not(at, value));
        }
        for &at in replaced.iter().rev() {
            changed[at / RUN] = true;
            self.kept[at] = read_or_not(at, &blocks[at]);
        }
        added.reverse();
        self.kept.extend(added);
        more
    }

    /// Reads `blocks` afresh, taking each block's step read last time
    /// from wherever it was. Answers whether any are left.
    fn read_moved(&mut self, read: &Reading<'_, impl Captions>, changed: &mut [bool]) -> bool {
        let blocks = read.blocks;
        let mut was = std::mem::take(&mut self.kept);
        // Found by their address.
        let mut moved: Option<HashMap<*const UiBlock, usize>> = None;
        let mut more = false;
        // At least one a pass, however short the budget.
        let mut read_new = 0;
        for (at, value) in blocks.iter().enumerate().rev() {
            let step = if read.again(value) {
                changed[at / RUN] = true;
                read.step(at, value)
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
                if found != Some(at) {
                    changed[at / RUN] = true;
                }
                match found {
                    Some(found) => std::mem::take(&mut was[found].1)
                        .into_iter()
                        .map(|step| Step { block: at, ..step })
                        .collect(),
                    None if read_new == 0 || read.started.elapsed() < read.budget => {
                        read_new += 1;
                        read.step(at, value)
                    }
                    None => {
                        more = true;
                        // Kept in its place unread: the next pass reads it.
                        self.kept.push((unread(), Vec::new()));
                        continue;
                    }
                }
            };
            self.kept.push((value.clone(), step));
        }
        self.kept.reverse();
        if blocks.len() != was.len()
            && let Some(last) = changed.last_mut()
        {
            *last = true;
        }
        more
    }

    /// The runs of the steps kept: those `changed` anew, the rest as
    /// they were.
    fn draw(&mut self, changed: &[bool]) {
        let was = std::mem::take(&mut self.runs);
        let mut drawn = was.iter().peekable();
        for (key, kept) in self.kept.chunks(RUN).enumerate() {
            while drawn.next_if(|run| run.key < key).is_some() {}
            let before = drawn.next_if(|run| run.key == key);
            if !changed[key] {
                // Its blocks are those read last time, so is its run.
                self.runs.extend(before.cloned());
                continue;
            }
            let steps: Vec<Step> = kept
                .iter()
                .flat_map(|(_, steps)| steps.iter().cloned())
                .collect();
            if steps.is_empty() {
                continue;
            }
            self.runs.push(match before {
                Some(before) if *before.steps == *steps => before.clone(),
                _ => StepsRun {
                    key,
                    drawn: DRAWN.fetch_add(1, Ordering::Relaxed),
                    pieces: pieces(&steps),
                    steps: steps.into(),
                },
            });
        }
    }
}

/// How many blocks a pass reads anew in their places before it takes them
/// for moved and looks for each by its address.
const IN_PLACE: usize = 4;

/// One pass's blocks and what it reads them with.
struct Reading<'a, C> {
    blocks: &'a [Arc<UiBlock>],
    now_ms: u64,
    captions: &'a C,
    recaption: bool,
    budget: Duration,
    started: std::time::Instant,
}

impl<C: Captions> Reading<'_, C> {
    /// Whether the block is read this pass however it was before: a
    /// running call's time, or words from the directory or the mail that
    /// moved on.
    fn again(&self, block: &UiBlock) -> bool {
        match lasts(block) {
            Lasts::Not => true,
            Lasts::Captioned => self.recaption,
            Lasts::Yes => false,
        }
    }

    fn step(&self, at: usize, value: &Arc<UiBlock>) -> Vec<Step> {
        step(at, value, self.now_ms, self.captions).map_or_else(Vec::new, in_parts)
    }
}

/// A block not read yet, kept in its place: no block's `Arc` is it, so
/// the next pass reads the block there.
fn unread() -> Arc<UiBlock> {
    Arc::new(UiBlock::Responded)
}

/// How long a block's step stays as read.
enum Lasts {
    /// However long after.
    Yes,
    /// Until the directory or the mail its words come from changes.
    Captioned,
    /// Not past this pass: a running call's time counts up.
    Not,
}

fn lasts(block: &UiBlock) -> Lasts {
    match block {
        UiBlock::Delivered { .. }
        | UiBlock::MessageDraft { .. }
        | UiBlock::AgentHeading { .. }
        | UiBlock::MailWritten { .. } => Lasts::Captioned,
        UiBlock::Tool(tool) if tool.status == UiToolStatus::Running => Lasts::Not,
        _ => Lasts::Yes,
    }
}

fn step(block: usize, value: &Arc<UiBlock>, now_ms: u64, captions: &impl Captions) -> Option<Step> {
    let step = |kind, head: String, body: Body| {
        Some(Step {
            block,
            part: 0,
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

/// `step` as it is laid out: a call's long output in [`parts`], the
/// first under its head. Its words are still made only when drawn.
fn in_parts(step: Step) -> Vec<Step> {
    let Body::Call { tool, source } = &step.body else {
        return vec![step];
    };
    let UiBlock::Tool(call) = &**tool else {
        return vec![step];
    };
    let Some(output) = steps::tool_output(call).filter(|output| output.len() > PART_BYTES) else {
        return vec![step];
    };
    parts(output)
        .into_iter()
        .enumerate()
        .map(|(part, range)| Step {
            part,
            head: match part {
                0 => step.head.clone(),
                _ => Arc::from(""),
            },
            body: Body::Part {
                tool: tool.clone(),
                source: source.clone(),
                range,
            },
            ..step.clone()
        })
        .collect()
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
pub fn at_block(steps: &Steps, block: usize) -> Option<usize> {
    steps
        .iter()
        .position(|step| step.block >= block)
        .or_else(|| steps.len().checked_sub(1))
}

/// The next (or, `back`, the previous) step from `from` that `wanted`.
pub fn seek(
    steps: &Steps,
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
        assert_eq!(at_block(&Steps::default(), 0), None);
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
            0,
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
            0,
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
        let words = |steps: &Steps| -> Vec<String> {
            steps
                .iter()
                .map(|step| step.body.words().into_owned())
                .collect()
        };
        let (steps, more) = read.steps(&blocks, 0, &Fixed, 0, Duration::ZERO);
        assert_eq!((words(&steps), more), (vec!["new".to_owned()], true));
        assert_eq!(steps[0].block, 2);
        let (steps, more) = read.steps(&blocks, 0, &Fixed, 0, Duration::ZERO);
        assert_eq!(words(&steps), ["middle", "new"]);
        assert!(more);
        let (steps, more) = read.steps(&blocks, 0, &Fixed, 0, Duration::ZERO);
        assert_eq!(words(&steps), ["old", "middle", "new"]);
        assert!(!more, "all read");
    }

    fn said(text: &str) -> Arc<UiBlock> {
        Arc::new(UiBlock::AssistantMessage {
            text: text.into(),
            phase: None,
        })
    }

    /// A pass keeps the run of every [`RUN`] blocks that did not change,
    /// the same `Rc`, and makes anew only the run a block changed in or
    /// was added to; a run whose blocks are new but whose steps are the
    /// same is kept too.
    #[test]
    fn a_pass_keeps_the_runs_whose_blocks_did_not_change() {
        let mut blocks: Vec<Arc<UiBlock>> =
            (0..2 * RUN + 3).map(|at| said(&at.to_string())).collect();
        let mut read = Read::default();
        let (first, _) = read.steps(&blocks, 0, &Fixed, 0, Duration::MAX);
        assert_eq!(
            first.runs().iter().map(|run| run.key).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(first.len(), 2 * RUN + 3);
        blocks[RUN + 1] = said("changed");
        blocks.push(said("new"));
        let (again, _) = read.steps(&blocks, 0, &Fixed, 0, Duration::MAX);
        let same = |a: &Steps, b: &Steps, run: usize| {
            Rc::ptr_eq(&a.runs()[run].steps, &b.runs()[run].steps)
        };
        assert!(same(&first, &again, 0), "nothing changed in it");
        assert!(!same(&first, &again, 1), "a block changed in it");
        assert!(!same(&first, &again, 2), "a block was added to it");
        assert_eq!(again[RUN + 1].body.words(), "changed");
        assert_eq!(again.last().map(|step| step.block), Some(2 * RUN + 3));
        // The same words in a new block: the run drawn before.
        blocks[RUN + 1] = said("changed");
        let (third, _) = read.steps(&blocks, 0, &Fixed, 0, Duration::MAX);
        assert!(same(&again, &third, 1));
        // Taken off the end: the last run is short of it.
        blocks.pop();
        let (fourth, _) = read.steps(&blocks, 0, &Fixed, 0, Duration::MAX);
        assert_eq!(fourth.len(), 2 * RUN + 3);
        assert_eq!(fourth.of_part(2 * RUN + 2, 0), Some(2 * RUN + 2));
        assert_eq!(fourth.of_part(2 * RUN + 3, 0), None);
    }

    /// Blocks that moved, as a block put before them moves them all, keep
    /// their steps, each now at its block's new place.
    #[test]
    fn moved_blocks_keep_their_steps_where_they_now_are() {
        let old: Vec<Arc<UiBlock>> = (0..IN_PLACE + 3).map(|at| said(&at.to_string())).collect();
        let mut read = Read::default();
        read.steps(&old, 0, &Fixed, 0, Duration::MAX);
        let mut blocks = vec![said("first")];
        blocks.extend(old.iter().cloned());
        let (steps, more) = read.steps(&blocks, 0, &Fixed, 0, Duration::MAX);
        assert!(!more);
        let read: Vec<(usize, String)> = steps
            .iter()
            .map(|step| (step.block, step.body.words().into_owned()))
            .collect();
        let mut expected = vec![(0, "first".to_owned())];
        expected.extend((0..IN_PLACE + 3).map(|at| (at + 1, at.to_string())));
        assert_eq!(read, expected);
    }

    /// A heading named from the directory is read again only when the
    /// captions move on, not on every pass.
    #[test]
    fn a_captioned_step_is_read_again_when_the_captions_move_on() {
        struct Counted(std::cell::Cell<usize>);
        impl Captions for Counted {
            fn agent(&self, agent: AgentId) -> String {
                self.0.set(self.0.get() + 1);
                Fixed.agent(agent)
            }
            fn delivery(&self, message: MessageId) -> Option<String> {
                Fixed.delivery(message)
            }
            fn write(&self, message: MessageId, version: Option<ChatSeq>) -> Option<String> {
                Fixed.write(message, version)
            }
        }
        let heading = Arc::new(UiBlock::AgentHeading {
            agent: AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(0)).unwrap(),
        });
        let blocks = [heading, said("work")];
        let captions = Counted(std::cell::Cell::new(0));
        let mut read = Read::default();
        let (first, _) = read.steps(&blocks, 0, &captions, 0, Duration::MAX);
        let (again, _) = read.steps(&blocks, 0, &captions, 0, Duration::MAX);
        assert_eq!(captions.0.get(), 1, "named once while the captions stay");
        assert!(Rc::ptr_eq(&first.runs()[0].steps, &again.runs()[0].steps));
        let (third, _) = read.steps(&blocks, 0, &captions, 1, Duration::MAX);
        assert_eq!(captions.0.get(), 2, "named again as they move on");
        assert!(
            Rc::ptr_eq(&first.runs()[0].steps, &third.runs()[0].steps),
            "the same words: the run drawn before"
        );
    }

    /// Steps are found by their place among all and by their block.
    #[test]
    fn steps_are_found_across_runs() {
        let blocks: Vec<Arc<UiBlock>> = (0..RUN + 2)
            .map(|at| match at {
                3 => Arc::new(UiBlock::Responded),
                _ => said(&at.to_string()),
            })
            .collect();
        let steps = steps(&blocks, 0, &Fixed);
        assert_eq!(steps.len(), RUN + 1, "the response's end is no step");
        assert_eq!(steps[3].block, 4);
        assert_eq!(steps[RUN].block, RUN + 1);
        assert_eq!(steps.run_of(RUN - 2), Some(0));
        assert_eq!(steps.run_of(RUN - 1), Some(1), "block 32 is the next run's");
        assert_eq!(steps.of_part(4, 0), Some(3));
        assert_eq!(steps.of_part(3, 0), None);
        assert_eq!(steps.get(RUN + 1), None);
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

    /// Parts end at a line's end, under [`PART_LINES`] lines and
    /// [`PART_BYTES`] bytes, and only a longer line is cut inside, at a
    /// letter's edge; together they are the words.
    #[test]
    fn long_words_are_cut_into_parts_at_line_ends() {
        let lines = vec!["ab"; 250].join("\n");
        assert_eq!(parts(&lines), [0..599, 600..749]);
        // 81 lines of 100 bytes and their newlines fit, 82 do not.
        let wide = vec!["x".repeat(100); 100].join("\n");
        assert_eq!(parts(&wide), [0..8180, 8181..10099]);
        // A line of three-byte letters longer than a part: cut on a letter.
        let euros = "€".repeat(6000);
        let words = format!("a\n{euros}\nb");
        let cut = parts(&words);
        assert_eq!(cut[0], 0..1);
        assert_eq!(cut[1], 2..2 + 8190);
        assert_eq!(cut[2], 2 + 8190..2 + 16380);
        assert_eq!(cut[3], 2 + 16380..2 + 18000);
        assert_eq!(cut[4], 18003..18004);
        assert_eq!(cut.len(), 5);
        let long: String = cut[1..4]
            .iter()
            .map(|range| &words[range.clone()])
            .collect();
        assert_eq!(long, euros);
    }

    /// A call's long output is a step for each part, the first under the
    /// call's head, laid out with the steps around it as rows allow; only
    /// its first part is an error to go to.
    #[test]
    fn a_long_output_is_a_step_for_each_part() {
        let mut call = tool(UiToolStatus::Error, 1, Some(2));
        // 300 lines of 32 bytes, as drawn: more than a part, in 200 lines.
        let output = (0..300)
            .map(|at| format!("{at:>30}"))
            .collect::<Vec<_>>()
            .join("\n");
        call.output = Some(output.clone());
        let shown = steps(
            &blocks(vec![
                UiBlock::AssistantMessage {
                    text: "Running.".into(),
                    phase: None,
                },
                UiBlock::Tool(call.clone()),
                UiBlock::AssistantMessage {
                    text: "Done.".into(),
                    phase: None,
                },
            ]),
            0,
            &Fixed,
        );
        let parts: Vec<_> = shown.iter().filter(|step| step.block == 1).collect();
        assert_eq!(parts.len(), 2, "200 lines, then 100");
        assert!(!parts[0].head.is_empty());
        assert!(parts[1].head.is_empty());
        assert_eq!(
            parts.iter().map(|step| step.part).collect::<Vec<_>>(),
            [0, 1]
        );
        let (source, _) = steps::tool_label(&call.name, &call.arguments, call.format);
        let whole = parts
            .iter()
            .map(|step| step.body.words().into_owned())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(Some(whole), steps::tool_detail(&call, &source));
        assert_eq!(shown.of_part(1, 1), Some(2));
        assert_eq!(shown.of_part(2, 0), Some(3));
        assert_eq!(
            shown.iter().filter(|step| step.is_error()).count(),
            1,
            "one call went wrong"
        );
        let pieces: Vec<_> = shown
            .pieces()
            .iter()
            .map(|piece| piece.steps.clone())
            .collect();
        // Two rows, then 202 and 100: the second part shares its piece
        // with the last step's two.
        assert_eq!(pieces, [0..1, 1..2, 2..4]);
        assert_eq!(shown.piece_of(1), Some(1));
        assert_eq!(shown.piece_of(3), Some(2));
        assert_eq!(shown.piece_of(4), None);
        // Just short of a part's length: one step, laid out with the rest.
        call.output = Some("x".repeat(PART_BYTES - 100));
        let short = steps(&blocks(vec![UiBlock::Tool(call)]), 0, &Fixed);
        assert_eq!(short.len(), 1);
        assert!(matches!(short[0].body, Body::Call { .. }));
    }

    /// A running call is read each pass; while its long output is the
    /// same, so is its run.
    #[test]
    fn a_running_long_output_read_again_keeps_its_run() {
        let mut call = tool(UiToolStatus::Running, 1, None);
        call.output = Some("y\n".repeat(PART_BYTES));
        let blocks = blocks(vec![UiBlock::Tool(call)]);
        let mut read = Read::default();
        let (first, _) = read.steps(&blocks, 5, &Fixed, 0, Duration::MAX);
        let (again, _) = read.steps(&blocks, 5, &Fixed, 0, Duration::MAX);
        assert!(first.len() > 1);
        assert!(Rc::ptr_eq(&first.runs()[0].steps, &again.runs()[0].steps));
    }
}
