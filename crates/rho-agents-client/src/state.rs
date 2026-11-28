//! How a client draws an agent: the block list and status it folds from
//! the workset rows and the live tail. Nothing here crosses the wire.

use rho_agent_types::{MessagePhase, ToolOutputStatus, UnixMs};
use senax_encoder::{Decode, Encode, Pack, Unpack};

use crate::protocol::transcript::{ArgumentsFormat, TextPhase};

/// One agent's transcript as a client draws it: a flat block list plus a
/// coarse status. Folded on the client from the mirror, with the runtime's
/// live frame layered after the last durable block.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct UiAgentState {
    /// Shared with the fold that made them, so taking the state after a
    /// row copies pointers, never text.
    pub blocks: Vec<std::sync::Arc<UiBlock>>,
    pub status: UiAgentStatus,
    /// Latest ephemeral runtime snapshot; absent when disconnected.
    pub runtime: Option<crate::protocol::transcript::RuntimeState>,
    /// Tokens occupying the model's context window after the latest
    /// response; `None` until the agent's first response.
    pub context_used: Option<u64>,
    /// Cumulative billable usage for this agent across all of its turns.
    #[senax(default)]
    pub usage: UiAgentUsage,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct UiAgentUsage {
    pub provider: String,
    pub total: crate::protocol::AgentUsageBucket,
}

// Every block lives behind an `Arc` in a transcript, so a small block
// pays the tool's size once per allocation, not per copy.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub enum UiBlock {
    UserMessage {
        text: String,
    },
    AssistantMessage {
        text: String,
        phase: Option<UiMessagePhase>,
    },
    Reasoning {
        text: String,
    },
    /// Where a workset's transcript turns from one agent's work to
    /// another's: the blocks after it, up to the next, are this agent's.
    /// Only a transcript that merges several agents has one.
    AgentHeading {
        agent: rho_agent_types::AgentId,
    },
    /// Host-owned tentative outgoing text while its notebook cell has not sent.
    MessageDraft {
        /// The agent writing it.
        from: rho_agent_types::AgentId,
        text: String,
    },
    Tool(UiTool),
    /// The point where a specific piece of mail was written. The mail remains
    /// in the thread even if the model's turn is rewound.
    MailWritten {
        message: rho_agent_types::MessageId,
        version: Option<rho_agent_types::ChatSeq>,
    },
    /// A model response completed, even if it had no visible text.
    /// This starts a fresh span of steps that can fail.
    Responded,
    Notice {
        text: String,
        /// How many times in a row it was said: an error a retry hit
        /// again reads once, with its count.
        times: u32,
    },
    /// A chat message an input handed the agent. The text is what the
    /// model read; the message itself, its sender and its words, is the
    /// chat store's to resolve.
    Delivered {
        message: rho_agent_types::MessageId,
        text: String,
    },
    /// What the agent says it is doing, from its status line. Last of all,
    /// just above the draft: the status bar is too narrow to hold it.
    Status {
        text: String,
    },
    Failure {
        kind: FailureKind,
        text: String,
        times: u32,
        since: UnixMs,
        at: UnixMs,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub enum FailureKind {
    Retrying { runtime: Option<String> },
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub enum UiAgentStatus {
    Idle,
    Streaming,
    Retrying {
        at: UnixMs,
    },
    ToolCalling {
        /// Deadline of the batch's armed `wait` call, if one is parked
        /// until a message arrives or the wall clock passes it.
        waiting: Option<UnixMs>,
    },
    UnfinishedTurn {
        outstanding_calls: usize,
    },
    /// The turn failed permanently; the error text is the trailing unsealed
    /// [`UiBlock::Failure`].
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct UiTool {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub preview: Option<String>,
    pub status: UiToolStatus,
    pub output: Option<String>,
    pub error: Option<String>,
    pub started_at: Option<UnixMs>,
    pub finished_at: Option<UnixMs>,
    #[senax(default)]
    pub timing: rho_agent_types::ExecTiming,
    /// Whether `arguments` is JSON or the raw text the model wrote. A text
    /// tool's arguments are shown as they are and never parsed.
    pub format: ArgumentsFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub enum UiToolStatus {
    Running,
    Success,
    Reported,
    Error,
    Cancelled,
    /// Its agent stopped working before any report closed it: not
    /// running. The report comes with the agent's next request.
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub enum UiMessagePhase {
    Commentary,
    FinalAnswer,
}

impl From<TextPhase> for UiMessagePhase {
    fn from(phase: TextPhase) -> Self {
        match phase {
            TextPhase::Commentary => Self::Commentary,
            TextPhase::FinalAnswer => Self::FinalAnswer,
        }
    }
}

impl From<MessagePhase> for UiMessagePhase {
    fn from(phase: MessagePhase) -> Self {
        match phase {
            MessagePhase::Commentary => Self::Commentary,
            MessagePhase::FinalAnswer => Self::FinalAnswer,
        }
    }
}

impl From<ToolOutputStatus> for UiToolStatus {
    fn from(status: ToolOutputStatus) -> Self {
        match status {
            ToolOutputStatus::Success => Self::Success,
            ToolOutputStatus::Error => Self::Error,
            ToolOutputStatus::Cancelled => Self::Cancelled,
        }
    }
}

/// Whether a block renders to anything at all, answered without rendering
/// it. History is composed only when a reader asks for it, so the shape of
/// the transcript — which blocks a reader could see, which turn an elision
/// plan covers — has to be answerable for blocks whose spans do not exist.
/// A screen's projection of the block, asked whether it drew anything,
/// must answer the same.
pub fn block_visible(block: &UiBlock) -> bool {
    match block {
        UiBlock::Reasoning { .. } | UiBlock::Responded => false,
        UiBlock::Tool(_)
        | UiBlock::MailWritten { .. }
        | UiBlock::Failure { .. }
        | UiBlock::AgentHeading { .. } => true,
        UiBlock::UserMessage { text }
        | UiBlock::AssistantMessage { text, .. }
        | UiBlock::MessageDraft { text, .. }
        | UiBlock::Notice { text, .. }
        | UiBlock::Status { text }
        | UiBlock::Delivered { text, .. } => !text.is_empty(),
    }
}
