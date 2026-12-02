//! A workset's raw log (`agents.Log`): one line per event, `time · agent
//! · kind · summary`, read straight from the workset rows the host sends
//! ([`LogEvent`]). Nothing is folded into a story: a line is one fact of
//! one row, and its payload is that fact whole, such as the prompt a
//! subagent was handed or what a command printed. The only joining is a
//! call's output onto the call's own line, so `enter` on a tool line shows
//! what it was asked and what it gave back.
//!
//! A line is stable once told: rows only append, and a later row only
//! adds a call's output or end to the line already there. Nothing here
//! draws: the screen is `rho-gui-agents`'s.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap};
use std::sync::{Arc, OnceLock};

use rho_agent_types::{AgentId, Role, UnixMs, Wpos};

use crate::protocol::transcript::{ArgumentsFormat, Item, Speaker};
use crate::protocol::worksets::{InputView, LogEvent};

/// Which line of the log one is, however the lines of other agents merge
/// around it: the row it came from, and which of that row's lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LineId {
    pub at: Wpos,
    pub part: u32,
}

/// What a line is about. A call's end is part of its kind, so a failed
/// call is an error line without a second field to agree with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// What a request handed the agent: the user's words, another agent's
    /// message, or Rho's.
    Prompt,
    Tool(Call),
    Reply,
    Thinking,
    /// A failure, or the agent stopping on one.
    Error,
    /// The agent was made or its spec changed.
    Agent,
    Compact,
    Rewind,
    Cancel,
    /// The agent wrote a message to its thread.
    Mail,
}

/// How a call stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Running,
    Done,
    Failed,
}

impl Kind {
    /// The word the line says it is.
    pub fn word(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Tool(_) => "tool",
            Self::Reply => "reply",
            Self::Thinking => "think",
            Self::Error => "error",
            Self::Agent => "agent",
            Self::Compact => "compact",
            Self::Rewind => "rewind",
            Self::Cancel => "cancel",
            Self::Mail => "mail",
        }
    }

    /// Whether `]e` stops on it: a failure, or a call that failed.
    pub fn is_error(self) -> bool {
        matches!(self, Self::Error | Self::Tool(Call::Failed))
    }
}

/// One event of the log.
#[derive(Clone, Debug)]
pub struct Line {
    pub id: LineId,
    pub agent: AgentId,
    pub time: UnixMs,
    pub kind: Kind,
    /// The first line of what it says, cut short.
    pub summary: String,
    /// Everything it says, nothing cut.
    payload: String,
    /// The summary and payload in lower case, as a filter's words match
    /// them: made the first time a filter reads the line, not on every
    /// filter of every line, and made again once its payload grows.
    lowered: OnceLock<String>,
}

impl Line {
    pub fn new(
        id: LineId,
        agent: AgentId,
        time: UnixMs,
        kind: Kind,
        summary: String,
        payload: String,
    ) -> Self {
        Self {
            id,
            agent,
            time,
            kind,
            summary,
            payload,
            lowered: OnceLock::new(),
        }
    }

    /// Everything it says, nothing cut.
    pub fn payload(&self) -> &str {
        &self.payload
    }

    /// Whether the line's words hold `word`, which is in lower case.
    fn holds(&self, word: &str) -> bool {
        self.lowered
            .get_or_init(|| format!("{}\n{}", self.summary, self.payload).to_lowercase())
            .contains(word)
    }

    /// Adds `more` to the payload.
    fn add(&mut self, more: &str) {
        self.payload.push_str(more);
        self.lowered = OnceLock::new();
    }
}

/// The same line, whether or not a filter has read it yet.
impl PartialEq for Line {
    fn eq(&self, other: &Self) -> bool {
        (
            self.id,
            self.agent,
            self.time,
            self.kind,
            &self.summary,
            &self.payload,
        ) == (
            other.id,
            other.agent,
            other.time,
            other.kind,
            &other.summary,
            &other.payload,
        )
    }
}

impl Eq for Line {}

/// How many characters a summary keeps.
const SUMMARY: usize = 160;

/// The first line of `text` with words in it, cut to [`SUMMARY`], with
/// `…` when anything was left out.
pub fn summary(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    let mut kept: String = first.chars().take(SUMMARY).collect();
    if kept.len() < first.len() || lines.next().is_some() {
        kept.truncate(kept.trim_end().len());
        kept.push('…');
    }
    kept
}

/// One agent's lines, oldest first, and what joins a call's later rows to
/// its line.
#[derive(Clone, Debug, Default)]
struct AgentLines {
    lines: Vec<Arc<Line>>,
    /// One past the newest row told.
    next: Wpos,
    /// When it was last opened or told anything ([`Logs::told`]).
    told: u64,
    /// Each call's line, by the call's id.
    calls: HashMap<String, usize>,
    /// Calls told since the last request that answered: the next answer is
    /// theirs.
    open: Vec<usize>,
}

impl AgentLines {
    fn tell(&mut self, agent: AgentId, at: Wpos, event: &LogEvent) {
        if at < self.next {
            return;
        }
        self.next = at.next();
        let time = event.at();
        let mut part = 0;
        let mut push =
            |lines: &mut Vec<Arc<Line>>, kind: Kind, summary: String, payload: String| {
                lines.push(Arc::new(Line::new(
                    LineId { at, part },
                    agent,
                    time,
                    kind,
                    summary,
                    payload,
                )));
                part += 1;
                lines.len() - 1
            };
        match event {
            LogEvent::WorksetCreated { .. } | LogEvent::Evaluated { .. } => {}
            LogEvent::AgentCreated { spec, .. } => {
                let words = format!("created on {}", spec.runtime_label());
                push(&mut self.lines, Kind::Agent, words.clone(), words);
            }
            LogEvent::AgentChanged { spec, .. } => {
                let words = format!("now on {}", spec.runtime_label());
                push(&mut self.lines, Kind::Agent, words.clone(), words);
            }
            LogEvent::CompactionRequested { .. } => {
                let words = "compaction asked for".to_owned();
                push(&mut self.lines, Kind::Compact, words.clone(), words);
            }
            LogEvent::Request {
                inputs,
                answers,
                compaction,
                timing,
                output,
                ..
            } => {
                if *answers {
                    let call = timing.as_ref().map(|timing| timing.call.as_str());
                    self.answer(call, output);
                }
                if *compaction {
                    let words = "compacted".to_owned();
                    push(&mut self.lines, Kind::Compact, words.clone(), words);
                }
                if !inputs.is_empty() {
                    let (summary, payload) = prompt(inputs);
                    push(&mut self.lines, Kind::Prompt, summary, payload);
                }
            }
            LogEvent::CellEnded { end, .. } => {
                if let Some(&index) = self.calls.get(end.call.as_str()) {
                    self.end(index, None, Some(end.failed));
                }
            }
            LogEvent::CallsEnded { calls, .. } => {
                for call in calls {
                    if let Some(&index) = self.calls.get(&call.id) {
                        self.end(index, Some(&call.output), Some(call.failed == Some(true)));
                    }
                }
            }
            LogEvent::Replied { items, .. } => {
                for item in items {
                    match item {
                        Item::Text { text, .. } => {
                            push(&mut self.lines, Kind::Reply, summary(text), text.clone());
                        }
                        Item::Reasoning { text } => {
                            push(&mut self.lines, Kind::Thinking, summary(text), text.clone());
                        }
                        Item::ToolCall {
                            id,
                            name,
                            arguments,
                            format,
                        } => {
                            let (summary, payload) = call(name, arguments, *format);
                            let index =
                                push(&mut self.lines, Kind::Tool(Call::Running), summary, payload);
                            self.calls.insert(id.clone(), index);
                            self.open.push(index);
                        }
                    }
                }
            }
            LogEvent::Rewound { to, .. } => {
                let words = format!("rewound to row {}", to.0);
                push(&mut self.lines, Kind::Rewind, words.clone(), words);
            }
            LogEvent::Failed {
                text,
                error,
                retrying,
                ..
            } => {
                let mut said = summary(error);
                if *retrying {
                    said.push_str(" · retrying");
                }
                let payload = match text.trim().is_empty() {
                    true => error.clone(),
                    false => format!("{error}\n\n{text}"),
                };
                push(&mut self.lines, Kind::Error, said, payload);
            }
            LogEvent::Stopped { error, .. } => {
                push(
                    &mut self.lines,
                    Kind::Error,
                    format!("stopped: {}", summary(error)),
                    error.clone(),
                );
            }
            LogEvent::ClaudeMessage { speaker, text, .. } => {
                let kind = match speaker {
                    Speaker::User | Speaker::Agent => Kind::Prompt,
                    Speaker::Assistant => Kind::Reply,
                };
                push(&mut self.lines, kind, summary(text), text.clone());
            }
            LogEvent::Cancelled { .. } => {
                for index in std::mem::take(&mut self.open) {
                    self.end(index, None, None);
                }
                let words = "cancelled by you".to_owned();
                push(&mut self.lines, Kind::Cancel, words.clone(), words);
            }
            LogEvent::MailWritten { message, .. } => {
                let words = format!("wrote message {}", message.0.0);
                push(&mut self.lines, Kind::Mail, words.clone(), words);
            }
        }
    }

    /// A request answered the open calls: `output` is the one named's, or
    /// the newest's when none is named.
    fn answer(&mut self, call: Option<&str>, output: &str) {
        let open = std::mem::take(&mut self.open);
        let named = call
            .and_then(|call| self.calls.get(call).copied())
            .filter(|index| open.contains(index))
            .or(open.last().copied());
        for index in open {
            let output = (Some(index) == named).then_some(output);
            self.end(index, output, None);
        }
    }

    /// A call's line, with its output and whether it failed when a row
    /// says so; one that still ran is done.
    fn end(&mut self, index: usize, output: Option<&str>, failed: Option<bool>) {
        let line = Arc::make_mut(&mut self.lines[index]);
        if let Some(output) = output.filter(|output| !output.is_empty()) {
            line.add("\n\n── output ──\n");
            line.add(output);
        }
        line.kind = match (line.kind, failed) {
            (_, Some(true)) => Kind::Tool(Call::Failed),
            (Kind::Tool(Call::Failed), _) => Kind::Tool(Call::Failed),
            _ => Kind::Tool(Call::Done),
        };
    }
}

/// A request's inputs as a line: the first one's words, and every one
/// whole under who wrote it.
fn prompt(inputs: &[InputView]) -> (String, String) {
    let role = |role: Role| match role {
        Role::User => "user",
        Role::Tool => "message",
        Role::System => "rho",
    };
    let first = &inputs[0];
    let mut said = format!("{}: {}", role(first.role), summary(&first.text));
    if inputs.len() > 1 {
        said.push_str(&format!(" (+{})", inputs.len() - 1));
    }
    let payload = inputs
        .iter()
        .map(|input| format!("[{}]\n{}", role(input.role), input.text.trim_end()))
        .collect::<Vec<_>>()
        .join("\n\n");
    (said, payload)
}

/// A call as a line: its name and the first of what it was given, and
/// everything it was given, a JSON object's fields one by one with their
/// text as written rather than escaped.
fn call(name: &str, arguments: &str, format: ArgumentsFormat) -> (String, String) {
    let fields = match format {
        ArgumentsFormat::Json => serde_json::from_str::<serde_json::Value>(arguments)
            .ok()
            .and_then(|value| match value {
                serde_json::Value::Object(fields) => Some(fields),
                _ => None,
            }),
        ArgumentsFormat::Text => None,
    };
    let Some(fields) = fields else {
        return (
            format!("{name} {}", summary(arguments)),
            format!("{name}\n{arguments}"),
        );
    };
    let text = |value: &serde_json::Value| match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let first = fields
        .values()
        .find(|value| value.is_string())
        .or(fields.values().next())
        .map(text)
        .unwrap_or_default();
    let payload = std::iter::once(name.to_owned())
        .chain(
            fields
                .iter()
                .map(|(key, value)| format!("{key}: {}", text(value))),
        )
        .collect::<Vec<_>>()
        .join("\n");
    (format!("{name} {}", summary(&first)), payload)
}

/// The logs this client holds open, by agent, and which of them are still
/// being read from their host.
#[derive(Default)]
pub struct Logs {
    agents: HashMap<AgentId, AgentLines>,
    reading: BTreeSet<AgentId>,
    /// How many times a log was opened or told anything: what each log
    /// was last stamped with ([`AgentLines::told`]).
    told: u64,
}

/// Where some agents' logs stand: the same while none of them is opened,
/// told anything or let go of, so their lines need not be merged again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Told(Vec<Option<u64>>);

impl Logs {
    /// An agent's log as the disk copy holds it, `reading` while the host
    /// reads the rest.
    pub fn open(&mut self, agent: AgentId, rows: &[(Wpos, LogEvent)], reading: bool) {
        self.reset(agent, rows);
        if reading {
            self.reading.insert(agent);
        } else {
            self.reading.remove(&agent);
        }
    }

    /// An agent's log read to its end, or as far as it could be: its rows
    /// have all been told.
    pub fn read(&mut self, agent: AgentId) {
        self.reading.remove(&agent);
    }

    fn reset(&mut self, agent: AgentId, rows: &[(Wpos, LogEvent)]) {
        self.told += 1;
        let mut lines = AgentLines {
            told: self.told,
            ..AgentLines::default()
        };
        for (at, event) in rows {
            lines.tell(agent, *at, event);
        }
        self.agents.insert(agent, lines);
    }

    /// Rows after what an open log holds: a page of its read, or what was
    /// pushed after. A row it holds already is told once.
    pub fn told(&mut self, agent: AgentId, rows: &[(Wpos, LogEvent)]) {
        if let Some(lines) = self.agents.get_mut(&agent) {
            self.told += 1;
            lines.told = self.told;
            for (at, event) in rows {
                lines.tell(agent, *at, event);
            }
        }
    }

    /// Where the logs of `agents` stand now.
    pub fn told_of(&self, agents: &[AgentId]) -> Told {
        Told(
            agents
                .iter()
                .map(|agent| self.agents.get(agent).map(|lines| lines.told))
                .collect(),
        )
    }

    pub fn forget(&mut self, agent: AgentId) {
        self.agents.remove(&agent);
        self.reading.remove(&agent);
    }

    /// Lets go of every log but those `keep` keeps.
    pub fn retain(&mut self, keep: impl Fn(AgentId) -> bool) {
        self.agents.retain(|agent, _| keep(*agent));
        self.reading.retain(|agent| keep(*agent));
    }

    /// Whether the agent's log is open.
    pub fn is_open(&self, agent: AgentId) -> bool {
        self.agents.contains_key(&agent)
    }

    /// Whether any of `agents` is not open yet or still being read.
    pub fn loading(&self, agents: &[AgentId]) -> bool {
        agents
            .iter()
            .any(|agent| !self.agents.contains_key(agent) || self.reading.contains(agent))
    }

    /// The lines of `agents` that `filter` admits, merged in the order the
    /// workset told them. Each agent's lines are in that order already, so
    /// this is one pass over them.
    pub fn lines(&self, agents: &[AgentId], filter: &Filter) -> Vec<Arc<Line>> {
        let held: Vec<&[Arc<Line>]> = agents
            .iter()
            .filter_map(|agent| self.agents.get(agent))
            .map(|held| held.lines.as_slice())
            .collect();
        let mut next: BinaryHeap<Reverse<(LineId, usize, usize)>> = held
            .iter()
            .enumerate()
            .filter_map(|(which, lines)| Some(Reverse((lines.first()?.id, which, 0))))
            .collect();
        let mut merged = Vec::with_capacity(held.iter().map(|lines| lines.len()).sum());
        while let Some(Reverse((_, which, at))) = next.pop() {
            let line = &held[which][at];
            if filter.admits(line) {
                merged.push(line.clone());
            }
            if let Some(after) = held[which].get(at + 1) {
                next.push(Reverse((after.id, which, at + 1)));
            }
        }
        merged
    }
}

/// What the user narrows the log to (`s` or `:filter`), as typed: each
/// word is a kind (`prompt`, `tool`, `error`), an agent or subagent of the
/// workset by its code or name, or else text the line must hold. A line
/// is shown when it is of one of the kinds named, by one of the agents
/// named, and holds every word of text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// What the user typed, which the screen shows while it holds.
    pub typed: String,
    kinds: Vec<Class>,
    agents: Vec<AgentId>,
    words: Vec<String>,
}

/// A kind a filter word names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Prompt,
    Tool,
    Error,
}

impl Class {
    fn of(word: &str) -> Option<Self> {
        Some(match word {
            "prompt" | "prompts" => Self::Prompt,
            "tool" | "tools" => Self::Tool,
            "error" | "errors" => Self::Error,
            _ => return None,
        })
    }

    fn admits(self, kind: Kind) -> bool {
        match self {
            Self::Prompt => kind == Kind::Prompt,
            Self::Tool => matches!(kind, Kind::Tool(_)),
            Self::Error => kind.is_error(),
        }
    }
}

impl Filter {
    /// `typed` read against the workset's agents, each with the names it
    /// answers to (its code, and its name when it has one).
    pub fn parse(typed: &str, agents: &[(AgentId, Vec<String>)]) -> Self {
        let mut filter = Self {
            typed: typed.split_whitespace().collect::<Vec<_>>().join(" "),
            ..Self::default()
        };
        for word in typed.split_whitespace() {
            let word = word.to_lowercase();
            if let Some(class) = Class::of(&word) {
                filter.kinds.push(class);
                continue;
            }
            let named = agents
                .iter()
                .find(|(_, names)| names.iter().any(|name| name.to_lowercase() == word));
            match named {
                Some((agent, _)) => filter.agents.push(*agent),
                None => filter.words.push(word),
            }
        }
        filter
    }

    /// Nothing is filtered out.
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty() && self.agents.is_empty() && self.words.is_empty()
    }

    pub fn admits(&self, line: &Line) -> bool {
        (self.kinds.is_empty() || self.kinds.iter().any(|class| class.admits(line.kind)))
            && (self.agents.is_empty() || self.agents.contains(&line.agent))
            && self.words.iter().all(|word| line.holds(word))
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::transcript::ExecId;
    use rho_agent_types::{AgentIdDomain, CellEnd};

    use super::*;
    use crate::protocol::worksets::CallView;

    fn agent(counter: u64) -> AgentId {
        AgentId::from_counter(counter, &AgentIdDomain(7)).unwrap()
    }

    fn replied(agent: AgentId, items: Vec<Item>) -> LogEvent {
        LogEvent::Replied {
            agent,
            items,
            compacted: false,
            usage: None,
            context_used: None,
            at: UnixMs(0),
        }
    }

    fn text(text: &str) -> Item {
        Item::Text {
            text: text.into(),
            phase: None,
        }
    }

    fn tool(id: &str, name: &str, arguments: &str) -> Item {
        Item::ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
            format: ArgumentsFormat::Json,
        }
    }

    fn request(agent: AgentId, inputs: &[(&str, Role)], answers: bool, output: &str) -> LogEvent {
        LogEvent::Request {
            agent,
            inputs: inputs
                .iter()
                .map(|(text, role)| InputView {
                    message: None,
                    text: (*text).into(),
                    role: *role,
                })
                .collect(),
            answers,
            compaction: false,
            timing: None,
            output: output.into(),
            at: UnixMs(0),
        }
    }

    fn rows(events: Vec<LogEvent>) -> Vec<(Wpos, LogEvent)> {
        events
            .into_iter()
            .enumerate()
            .map(|(at, event)| (Wpos(at as u64 * 2), event))
            .collect()
    }

    fn open(logs: &mut Logs, agent: AgentId, events: Vec<LogEvent>) {
        logs.open(agent, &rows(events), false);
    }

    /// A subagent's prompt is a long JSON string: the line says its first
    /// line and its payload holds every line as written, unescaped.
    #[test]
    fn a_cut_summary_has_no_space_before_its_ellipsis() {
        // The 160th character is the space after `acceptance`
        let text = format!("{} acceptance checks", "x".repeat(SUMMARY - 12));
        assert_eq!(&text[SUMMARY - 1..SUMMARY], " ");
        assert!(
            summary(&text).ends_with("acceptance…"),
            "{}",
            summary(&text)
        );
        assert_eq!(summary("first line \nsecond"), "first line…");
    }

    #[test]
    fn a_line_expands_to_its_whole_payload_not_its_summary() {
        let lead = agent(1);
        let prompt =
            "Review the clock test.\nLook at retry.rs line 40.\nReport back in one message.";
        let arguments =
            serde_json::json!({ "description": "review", "prompt": prompt }).to_string();
        let mut logs = Logs::default();
        open(
            &mut logs,
            lead,
            vec![
                replied(lead, vec![tool("c1", "Task", &arguments)]),
                LogEvent::CallsEnded {
                    agent: lead,
                    calls: vec![CallView {
                        id: "c1".into(),
                        output: "all three retries pass".into(),
                        failed: Some(false),
                    }],
                    at: UnixMs(0),
                },
            ],
        );
        let lines = logs.lines(&[lead], &Filter::default());
        let [line] = &lines[..] else {
            panic!("one line: {lines:?}");
        };
        assert_eq!(line.summary, "Task review");
        assert!(line.payload().contains(prompt), "{}", line.payload());
        assert!(line.payload().contains("all three retries pass"));
        assert!(!line.summary.contains("Report back"));
        assert_eq!(line.kind, Kind::Tool(Call::Done));

        // A long first line is cut in the summary and whole in the payload.
        let long = "x".repeat(SUMMARY + 40);
        open(&mut logs, lead, vec![replied(lead, vec![text(&long)])]);
        let line = &logs.lines(&[lead], &Filter::default())[0];
        assert_eq!(line.summary.chars().count(), SUMMARY + 1);
        assert_eq!(line.payload(), long);
    }

    /// A filter that read a call's line before its output came matches
    /// words of the output once it has: the line's words are read again
    /// when they grow, and in any case.
    #[test]
    fn a_filter_finds_words_a_call_s_output_added_later() {
        let lead = agent(1);
        let mut logs = Logs::default();
        open(
            &mut logs,
            lead,
            vec![replied(
                lead,
                vec![tool("c1", "exec", r#"{"code":"run()"}"#)],
            )],
        );
        let names = [(lead, vec!["eng-0001".to_owned()])];
        let traceback = Filter::parse("TraceBack", &names);
        let running = logs.lines(&[lead], &Filter::default());
        assert!(!traceback.admits(&running[0]));
        assert!(Filter::parse("RUN()", &names).admits(&running[0]));
        logs.told(
            lead,
            &[(
                Wpos(1),
                LogEvent::CallsEnded {
                    agent: lead,
                    calls: vec![CallView {
                        id: "c1".into(),
                        output: "Traceback: boom".into(),
                        failed: Some(true),
                    }],
                    at: UnixMs(0),
                },
            )],
        );
        let ended = logs.lines(&[lead], &Filter::default());
        assert!(traceback.admits(&ended[0]), "{}", ended[0].payload());
    }

    /// A request's output is the open call's, whichever runtime ran it,
    /// and a failed cell makes the call an error line.
    #[test]
    fn a_call_takes_its_answer_and_its_failure() {
        let lead = agent(1);
        let mut logs = Logs::default();
        open(
            &mut logs,
            lead,
            vec![
                request(lead, &[("fix the clock test", Role::User)], false, ""),
                replied(
                    lead,
                    vec![text("on it"), tool("e1", "exec", r#"{"code":"run()"}"#)],
                ),
                LogEvent::CellEnded {
                    agent: lead,
                    end: CellEnd {
                        call: ExecId::try_from("e1").unwrap(),
                        at: UnixMs(0),
                        failed: true,
                    },
                    at: UnixMs(0),
                },
                request(lead, &[], true, "Traceback: boom"),
            ],
        );
        let lines = logs.lines(&[lead], &Filter::default());
        let kinds: Vec<_> = lines.iter().map(|line| line.kind).collect();
        assert_eq!(kinds, [Kind::Prompt, Kind::Reply, Kind::Tool(Call::Failed)]);
        assert_eq!(lines[0].summary, "user: fix the clock test");
        assert!(lines[2].payload().ends_with("Traceback: boom"));
        assert!(lines[2].kind.is_error());
    }

    /// Two agents' lines merge in the order their workset told them.
    #[test]
    fn agents_merge_in_workset_order() {
        let (lead, helper) = (agent(1), agent(2));
        let mut logs = Logs::default();
        logs.open(
            lead,
            &[
                (Wpos(1), replied(lead, vec![text("one")])),
                (Wpos(4), replied(lead, vec![text("three")])),
            ],
            false,
        );
        logs.open(
            helper,
            &[(Wpos(2), replied(helper, vec![text("two")]))],
            true,
        );
        assert!(logs.loading(&[lead, helper]));
        logs.told(helper, &[(Wpos(5), replied(helper, vec![text("four")]))]);
        let said = |logs: &Logs, filter: &Filter| -> Vec<String> {
            logs.lines(&[lead, helper], filter)
                .iter()
                .map(|line| line.summary.clone())
                .collect()
        };
        assert_eq!(
            said(&logs, &Filter::default()),
            ["one", "two", "three", "four"]
        );
        let words = Filter::parse("o", &[]);
        assert_eq!(said(&logs, &words), ["one", "two", "four"], "filtered");
        // A row told again is not a second line.
        logs.told(helper, &[(Wpos(5), replied(helper, vec![text("four")]))]);
        assert_eq!(logs.lines(&[lead, helper], &Filter::default()).len(), 4);
    }

    /// Where logs stand moves only for the log told something: rows for
    /// another agent leave a screen's lines as they were.
    #[test]
    fn a_log_stands_still_while_others_are_told() {
        let (lead, helper, other) = (agent(1), agent(2), agent(3));
        let mut logs = Logs::default();
        logs.open(lead, &[], false);
        logs.open(helper, &[], false);
        logs.open(other, &[], false);
        let before = logs.told_of(&[lead, helper]);
        logs.told(other, &[(Wpos(1), replied(other, vec![text("elsewhere")]))]);
        assert_eq!(logs.told_of(&[lead, helper]), before);
        logs.told(helper, &[(Wpos(2), replied(helper, vec![text("here")]))]);
        let told = logs.told_of(&[lead, helper]);
        assert_ne!(told, before);
        logs.forget(lead);
        assert_ne!(logs.told_of(&[lead, helper]), told, "a log let go of moves");
    }

    fn line(agent: AgentId, kind: Kind, summary: &str) -> Line {
        Line::new(
            LineId {
                at: Wpos(0),
                part: 0,
            },
            agent,
            UnixMs(0),
            kind,
            summary.into(),
            summary.into(),
        )
    }

    /// `prompt` names the kind, never the word: a reply that says
    /// "prompt" is not a prompt line.
    #[test]
    fn a_kind_word_filters_by_kind_not_by_text() {
        let lead = agent(1);
        let filter = Filter::parse("prompt", &[]);
        assert!(filter.admits(&line(lead, Kind::Prompt, "user: fix it")));
        assert!(!filter.admits(&line(lead, Kind::Reply, "the prompt was unclear")));
        let error = Filter::parse("error", &[]);
        assert!(error.admits(&line(lead, Kind::Tool(Call::Failed), "exec")));
        assert!(!error.admits(&line(lead, Kind::Tool(Call::Done), "exec error handling")));
    }

    /// A subagent's code or name narrows to its lines; with a kind, to its
    /// lines of that kind; any other word is text.
    #[test]
    fn a_subagent_name_filters_by_agent() {
        let (lead, helper) = (agent(1), agent(2));
        let names = [
            (lead, vec!["eng-0001".to_owned()]),
            (helper, vec!["eng-0002".to_owned(), "Reviewer".to_owned()]),
        ];
        let by_name = Filter::parse("reviewer", &names);
        assert!(by_name.admits(&line(helper, Kind::Reply, "looks fine")));
        assert!(!by_name.admits(&line(lead, Kind::Reply, "ask the reviewer")));
        let prompts = Filter::parse(" eng-0002   prompt ", &names);
        assert_eq!(prompts.typed, "eng-0002 prompt");
        assert!(prompts.admits(&line(helper, Kind::Prompt, "review this")));
        assert!(!prompts.admits(&line(helper, Kind::Reply, "review this")));
        assert!(!prompts.admits(&line(lead, Kind::Prompt, "review this")));
        let text = Filter::parse("Retry", &names);
        assert!(text.admits(&line(lead, Kind::Reply, "the retry clock")));
        assert!(!text.admits(&line(lead, Kind::Reply, "the clock")));
        assert!(Filter::parse("  ", &names).is_empty());
    }
}
