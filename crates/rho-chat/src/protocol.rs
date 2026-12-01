//! The chat protocol ([`rho_rpc::protocol::Protocol::Chat`]): a host's log
//! as it grows, and what the user says in it.
//!
//! The session ([`Open::Session`]) carries the log from where the client
//! holds it. Everything the user does is one call ([`Open::Request`]), on a
//! stream of its own. The events themselves are
//! [`rho_agent_types::ChatEvent`]: the vocabulary is the host's, this is
//! only how it crosses the wire.

use bytes::{Buf, BytesMut};
use rho_agent_types::{
    ChatRecord, ChatSeq, ContentPart, EndpointId, MessageId, ProjectChange, ProjectConfig,
    ProjectId, ProjectMode, ProjectName, RuntimeCatalogue, RuntimeLabel, ThreadWork,
};
use senax_encoder::{Decode, Decoder, Encode, Encoder, Pack, Packer, Unpack, Unpacker};

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub enum Open {
    Session,
    Request(Request),
}

impl rho_rpc::protocol::ProtocolOpen for Open {
    const PROTOCOL: rho_rpc::protocol::Protocol = rho_rpc::protocol::Protocol::Chat;

    fn debug_reply(&self, frame: &[u8]) -> Option<String> {
        match self {
            Self::Request(request) => Some(request.debug_answer(frame)),
            Self::Session => None,
        }
    }
}

rho_rpc::calls! {
    pub enum Request {
        /// A message from the user. Logged once per `client_id`.
        Post(Post) -> MessageId;
        /// Post under a project and start the idea using the host's settings.
        PostIdea(PostIdea) -> PostIdeaReply;
        RetryIdea(RetryIdea) -> MessageId;
        CreateProject(CreateProject) -> ProjectId;
        ChangeProject(ChangeProject) -> ();
        /// Names a thread; an empty name takes the name back.
        Name(Name) -> ();
        /// Looks up the project part of `project@host`. The GUI owns host aliases.
        ResolveProject(ResolveProject) -> Option<Project>;
        /// What a `chat.Mock` island sent back to the agent that wrote it.
        MockEvent(MockEvent) -> ();
    }
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct Post {
    /// The client's own random name for the message, so a resend after a
    /// lost answer is logged once.
    pub client_id: u64,
    /// The thread it goes in; none starts a root.
    pub parent: Option<MessageId>,
    /// The card seen when the user opened the thread, not a recipient.
    pub settles: Option<rho_agent_types::MessageVersion>,
    pub content: Vec<ContentPart>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct PostIdea {
    pub client_id: u64,
    pub project: ProjectId,
    /// An explicit answer; without one the host keeps a standing agent's
    /// runtime or uses the project's default for a new agent.
    pub runtime: Option<RuntimeLabel>,
    /// The idea's `in:` line: `One` for the project's standing agent,
    /// `PerIdea` for a fresh agent in a fresh workset. Without one, the
    /// project's mode.
    pub mode: Option<ProjectMode>,
    pub content: Vec<ContentPart>,
    /// The name this device uses for the host, for a failed start's mail.
    pub host_label: String,
}

/// A runtime refusal happens before posting. The client can drop that
/// attempt without discarding the draft; lost transport still means retry.
#[derive(Clone, Debug, PartialEq, Pack, Unpack)]
pub enum PostIdeaReply {
    Posted(MessageId),
    RuntimeRefused(String),
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct RetryIdea {
    pub client_id: u64,
    pub failed_start: MessageId,
    pub content: Vec<ContentPart>,
    pub host_label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct CreateProject {
    pub name: ProjectName,
    pub config: ProjectConfig,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct ChangeProject {
    pub project: ProjectId,
    pub change: ProjectChange,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct Name {
    pub thread: MessageId,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct ResolveProject {
    pub name: String,
}

/// What an agent's `chat.Mock` island sent back, from a click or from its
/// own script alike. The island names no thread and no agent: the host
/// gives the payload to the agent that wrote `island`, in that message's
/// thread, and only while `island` is the version whose words hold the
/// island. It is no reply: nothing enters the log, so no card settles.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct MockEvent {
    /// The message the island is in, at the version the window ran.
    pub island: rho_agent_types::MessageVersion,
    pub payload: MockPayload,
}

/// The most a [`MockPayload`] holds, in bytes of its JSON text.
pub const MOCK_PAYLOAD_LIMIT: usize = 4096;

/// One JSON value an island sent, as its text: at most
/// [`MOCK_PAYLOAD_LIMIT`] bytes, checked wherever one is made, read off the
/// wire included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MockPayload(String);

impl MockPayload {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MOCK_PAYLOAD_LIMIT {
            return Err(format!(
                "a mock event holds at most {MOCK_PAYLOAD_LIMIT} bytes, not {}",
                text.len()
            ));
        }
        serde_json::from_str::<serde::de::IgnoredAny>(text)
            .map_err(|error| format!("a mock event is one JSON value: {error}"))?;
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Encoder for MockPayload {
    fn encode(&self, writer: &mut BytesMut) -> senax_encoder::Result<()> {
        self.0.encode(writer)
    }

    fn is_default(&self) -> bool {
        false
    }
}

impl Decoder for MockPayload {
    fn decode(reader: &mut impl Buf) -> senax_encoder::Result<Self> {
        Self::parse(&String::decode(reader)?).map_err(senax_encoder::EncoderError::Decode)
    }
}

impl Packer for MockPayload {
    fn pack(&self, writer: &mut BytesMut) -> senax_encoder::Result<()> {
        self.0.pack(writer)
    }
}

impl Unpacker for MockPayload {
    fn unpack(reader: &mut impl Buf) -> senax_encoder::Result<Self> {
        Self::parse(&String::unpack(reader)?).map_err(senax_encoder::EncoderError::Decode)
    }
}

/// A project: its anchor's id, its name (the anchor's thread name), and
/// its settings. A client shows its name alone, or with its own alias for
/// the host when two hosts have a project of that name (`names`).
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub config: ProjectConfig,
}

/// What a client says on its session.
#[derive(Clone, Debug, PartialEq, Pack, Unpack)]
pub enum ClientFrame {
    /// After [`ServerFrame::Hello`]: the newest event this client holds
    /// (zero for none). The host sends every later one, then each new one.
    Follow { since: ChatSeq },
}

/// What a host says on its session.
#[derive(Clone, Debug, PartialEq, Pack, Unpack)]
pub enum ServerFrame {
    /// The first frame: the newest event on the host, the host's iroh
    /// identity, which names its log and its threads wherever a copy is
    /// held, and the runtimes the host offers.
    Hello {
        head: ChatSeq,
        host: EndpointId,
        runtimes: RuntimeCatalogue,
    },
    /// Events in log order: the answer to `Follow`, paged, then each new
    /// one.
    Messages { records: Vec<ChatRecord> },
    /// What the agents of each thread do now, as a full replacement; an
    /// omitted thread has no agent at work. This is not part of the mail
    /// log and carries no cursor.
    Work {
        threads: Vec<(MessageId, ThreadWork)>,
    },
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{Address, AgentId, AgentIdDomain, ChatEvent, Stop, UnixMs, Voice};

    use super::*;

    fn round_trips<
        T: senax_encoder::Packer + senax_encoder::Unpacker + PartialEq + std::fmt::Debug,
    >(
        frame: T,
    ) {
        let bytes = senax_encoder::pack(&frame).unwrap();
        let back: T = senax_encoder::unpack(&mut &bytes[..]).unwrap();
        assert_eq!(back, frame);
    }

    #[test]
    fn frames_and_requests_round_trip() {
        let agent = AgentId::from_counter(3, &AgentIdDomain(7)).unwrap();
        round_trips(ClientFrame::Follow { since: ChatSeq(9) });
        let project = ProjectId(MessageId(ChatSeq(2)));
        let config = ProjectConfig {
            place: rho_agent_types::ProjectPlace::parse("git@github.com:owner/reef").unwrap(),
            mode: rho_agent_types::ProjectMode::PerIdea,
            runtime: RuntimeLabel::parse("haiku-xhigh").unwrap(),
        };
        round_trips(Open::Request(
            CreateProject {
                name: ProjectName::parse("reef").unwrap(),
                config: config.clone(),
            }
            .into(),
        ));
        round_trips(Open::Request(
            ChangeProject {
                project,
                change: ProjectChange::Runtime(RuntimeLabel::parse("sol-medium").unwrap()),
            }
            .into(),
        ));
        round_trips(Open::Request(
            PostIdea {
                client_id: 17,
                project,
                runtime: Some(RuntimeLabel::parse("sol-high").unwrap()),
                mode: Some(ProjectMode::PerIdea),
                content: vec![ContentPart::Text {
                    text: "New idea".into(),
                }],
                host_label: "lab".into(),
            }
            .into(),
        ));
        round_trips(ServerFrame::Work {
            threads: vec![
                (MessageId(ChatSeq(14)), ThreadWork::Working),
                (MessageId(ChatSeq(15)), ThreadWork::StoppedByYou),
                (
                    MessageId(ChatSeq(16)),
                    ThreadWork::Stuck {
                        provider: "gpt".into(),
                        trouble: rho_agent_types::ModelTrouble::Key,
                        since: UnixMs(1_764_500_000_000),
                    },
                ),
                (
                    MessageId(ChatSeq(17)),
                    ThreadWork::AllowanceEmpty {
                        account: "work".into(),
                        since: UnixMs(1_764_500_000_000),
                    },
                ),
            ],
        });
        round_trips(ServerFrame::Work {
            threads: Vec::new(),
        });
        round_trips(Open::Request(
            ResolveProject {
                name: "tide".into(),
            }
            .into(),
        ));
        round_trips(rho_rpc::protocol::Answer::Done(Some(Project {
            id: project,
            name: "tide".into(),
            config: config.clone(),
        })));
        round_trips(ServerFrame::Hello {
            head: ChatSeq(2),
            host: EndpointId([7; 32]),
            runtimes: RuntimeCatalogue::host(),
        });
        round_trips(ServerFrame::Messages {
            records: vec![
                ChatRecord {
                    seq: ChatSeq(4),
                    at: UnixMs(5),
                    event: ChatEvent::Posted {
                        voice: Voice::ToAgent(agent),
                        parent: Some(MessageId(ChatSeq(2))),
                        retry_of: None,
                        thread_reply: None,
                        from: Address::Agent(agent),
                        content: vec![ContentPart::Text { text: "hi".into() }],
                    },
                },
                ChatRecord {
                    seq: ChatSeq(5),
                    at: UnixMs(6),
                    event: ChatEvent::Reparented {
                        message: MessageId(ChatSeq(4)),
                        parent: None,
                    },
                },
            ],
        });
        round_trips(ServerFrame::Messages {
            records: vec![
                ChatRecord {
                    seq: ChatSeq(8),
                    at: UnixMs(19),
                    event: ChatEvent::Edited {
                        message: MessageId(ChatSeq(4)),
                        content: vec![ContentPart::Text {
                            text: "fixed".into(),
                        }],
                    },
                },
                ChatRecord {
                    seq: ChatSeq(9),
                    at: UnixMs(22),
                    event: ChatEvent::Deleted {
                        message: MessageId(ChatSeq(5)),
                    },
                },
                ChatRecord {
                    seq: ChatSeq(10),
                    at: UnixMs(28),
                    event: ChatEvent::Revised {
                        message: MessageId(ChatSeq(4)),
                        author: agent,
                        content: vec![ContentPart::Text {
                            text: "Clock B?".into(),
                        }],
                    },
                },
                ChatRecord {
                    seq: ChatSeq(11),
                    at: UnixMs(29),
                    event: ChatEvent::Posted {
                        voice: Voice::Message,
                        parent: Some(MessageId(ChatSeq(7))),
                        retry_of: Some(MessageId(ChatSeq(6))),
                        thread_reply: None,
                        from: Address::System {
                            agent,
                            stop: Stop::Stuck,
                            since: UnixMs(23),
                        },
                        content: vec![ContentPart::Text {
                            text: "stuck · retries".into(),
                        }],
                    },
                },
                ChatRecord {
                    seq: ChatSeq(12),
                    at: UnixMs(30),
                    event: ChatEvent::Project {
                        project,
                        config: config.clone(),
                    },
                },
            ],
        });
        round_trips(Open::Request(
            Post {
                client_id: 7,
                parent: Some(MessageId(ChatSeq(2))),
                settles: Some(rho_agent_types::MessageVersion {
                    message: MessageId(ChatSeq(4)),
                    version: ChatSeq(8),
                }),
                content: vec![ContentPart::Text {
                    text: "root".into(),
                }],
            }
            .into(),
        ));
        round_trips(Open::Request(
            Name {
                thread: MessageId(ChatSeq(4)),
                name: "Fix it".into(),
            }
            .into(),
        ));
        round_trips(rho_rpc::protocol::Answer::Done(MessageId(ChatSeq(3))));
        round_trips(Open::Request(
            MockEvent {
                island: rho_agent_types::MessageVersion {
                    message: MessageId(ChatSeq(4)),
                    version: ChatSeq(8),
                },
                payload: MockPayload::parse(r#"{"pick":"b"}"#).unwrap(),
            }
            .into(),
        ));
    }

    /// A payload past the limit, or text that is not one JSON value, is
    /// refused where it is made and where it is read off the wire.
    #[test]
    fn a_mock_payload_is_one_bounded_json_value_wherever_it_is_made() {
        let at_limit = format!("\"{}\"", "x".repeat(MOCK_PAYLOAD_LIMIT - 2));
        assert!(MockPayload::parse(&at_limit).is_ok());
        let over = format!("\"{}\"", "x".repeat(MOCK_PAYLOAD_LIMIT - 1));
        for bad in [over.as_str(), "", "undefined", "{\"a\":1} {}", "{\"a\":"] {
            assert!(MockPayload::parse(bad).is_err(), "{bad}");
            let packed = senax_encoder::pack(&bad.to_owned()).unwrap();
            assert!(
                senax_encoder::unpack::<MockPayload>(&mut packed.as_ref()).is_err(),
                "{bad}"
            );
        }
        for good in ["1", "\"b\"", "[1,{\"x\":null}]"] {
            let packed = senax_encoder::pack(&good.to_owned()).unwrap();
            let back = senax_encoder::unpack::<MockPayload>(&mut packed.as_ref()).unwrap();
            assert_eq!(back.as_str(), good);
        }
    }
}
