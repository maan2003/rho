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
    ChatRecord, ChatSeq, ContentPart, Directives, EndpointId, LabelBinding, LabelName, MessageId,
    RuntimeCatalogue, ThreadWork,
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
        /// A message from the user in a thread, or under a message as a
        /// tangent. Logged once per `client_id`.
        Post(Post) -> MessageId;
        /// A new thread: its opening words, posted as a root, and the work
        /// they start (`agents.a new thread starts the work automatically`).
        /// Logged and started once per `client_id`.
        StartThread(StartThread) -> Started;
        /// A reply to a start the host refused before any agent existed,
        /// which starts it again.
        RetryStart(RetryStart) -> MessageId;
        /// Names a thread; an empty name takes the name back.
        Name(Name) -> ();
        /// What a `chat.Mock` island sent back to the agent that wrote it.
        MockEvent(MockEvent) -> ();
        /// A thread's canvas as the host holds it now, if it has one
        /// (`chat.Canvas`).
        Canvas(CanvasOf) -> Option<CanvasSource>;
        /// The labels a thread carries, whole.
        TagThread(TagThread) -> ();
        RenameLabel(RenameLabel) -> ();
        RemoveLabel(RemoveLabel) -> ();
        /// A label the user makes: a plain tag, or one that binds a
        /// workspace or a swarm. Refused when the name is taken.
        CreateLabel(CreateLabel) -> ();
    }
}

/// The thread whose canvas is asked for.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct CanvasOf {
    pub thread: MessageId,
}

/// A thread's canvas: the agent that drew it, the seq of the
/// [`rho_agent_types::ChatEvent::Canvas`] that set it, and its source, a
/// JSX module as a mock's is.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct CanvasSource {
    pub agent: rho_agent_types::AgentId,
    pub version: rho_agent_types::ChatSeq,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct Post {
    /// The client's own random name for the message, so a resend after a
    /// lost answer is logged once.
    pub client_id: u64,
    /// The thread it goes in, or the message a tangent hangs under.
    pub parent: MessageId,
    /// The card seen when the user opened the thread, not a recipient.
    pub settles: Option<rho_agent_types::MessageVersion>,
    /// The labels the reply's words name: the thread carries them from
    /// now on, and a swarm's standing agent among them joins it.
    pub labels: Vec<LabelName>,
    pub content: Vec<ContentPart>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct StartThread {
    pub client_id: u64,
    /// The labels the opening words name, as this host calls them: the
    /// thread carries them, a swarm's standing agent among them joins it,
    /// and with none a fresh agent starts, in the repository or directory
    /// a label among them binds.
    pub labels: Vec<LabelName>,
    /// What the words say beside the labels; these win over what a label
    /// binds.
    pub directives: Directives,
    pub content: Vec<ContentPart>,
    /// The name this device uses for the host, for a refused start's stop.
    pub host_label: String,
}

/// A started thread: its root. A start the host refuses is still a
/// thread, with a `failed` stop in it. The label a `:repo` makes comes
/// later, in the log, once its clone succeeds.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct Started {
    pub thread: MessageId,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct RetryStart {
    pub client_id: u64,
    /// The `failed` stop being answered.
    pub failed_start: MessageId,
    /// Labels the reply names, added to the thread's.
    pub labels: Vec<LabelName>,
    /// What the reply names, over what the start was given.
    pub directives: Directives,
    pub content: Vec<ContentPart>,
    pub host_label: String,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct Name {
    pub thread: MessageId,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct TagThread {
    pub thread: MessageId,
    pub labels: Vec<LabelName>,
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
    pub cause: MockCause,
}

/// What made an island send an event, as the run of its script that sent
/// it saw. A window runs an island's script afresh each time its thread
/// comes into view, so a script that sends as it loads sends the same
/// events on every visit, on every device: the host gives the agent a
/// [`MockCause::Script`] event only when no earlier run of the same island
/// sent one that far.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub enum MockCause {
    /// The reader had pressed or typed in the island during this run.
    Reader,
    /// The script alone, before the reader acted in this run: the run's
    /// `nth` such event, counting from 0.
    Script { nth: u32 },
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

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct RenameLabel {
    pub from: LabelName,
    pub to: LabelName,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct RemoveLabel {
    pub name: LabelName,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct CreateLabel {
    pub name: LabelName,
    pub binding: LabelBinding,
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
    use rho_agent_types::{
        Address, AgentId, AgentIdDomain, ChatEvent, LabelBinding, RuntimeLabel, Stop, UnixMs, Voice,
    };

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

    fn label(name: &str) -> LabelName {
        LabelName::parse(name).unwrap()
    }

    #[test]
    fn frames_and_requests_round_trip() {
        let agent = AgentId::from_counter(3, &AgentIdDomain(7)).unwrap();
        round_trips(ClientFrame::Follow { since: ChatSeq(9) });
        round_trips(Open::Request(
            StartThread {
                client_id: 17,
                labels: vec![label("roboman"), label("rho")],
                directives: Directives {
                    repo: Some("git@github.com:org/tide.git".into()),
                    dir: None,
                    model: Some(RuntimeLabel::parse("sol-high").unwrap()),
                },
                content: vec![ContentPart::Text {
                    text: "audit retries".into(),
                }],
                host_label: "lab".into(),
            }
            .into(),
        ));
        round_trips(rho_rpc::protocol::Answer::Done(Started {
            thread: MessageId(ChatSeq(4)),
        }));
        round_trips(Open::Request(
            RetryStart {
                client_id: 18,
                failed_start: MessageId(ChatSeq(5)),
                labels: Vec::new(),
                directives: Directives {
                    dir: Some("~/src/tide".into()),
                    ..Directives::default()
                },
                content: vec![ContentPart::Text {
                    text: "again".into(),
                }],
                host_label: "lab".into(),
            }
            .into(),
        ));
        round_trips(Open::Request(
            TagThread {
                thread: MessageId(ChatSeq(4)),
                labels: vec![label("flaky")],
            }
            .into(),
        ));
        round_trips(Open::Request(
            RenameLabel {
                from: label("tide"),
                to: label("org/tide"),
            }
            .into(),
        ));
        round_trips(Open::Request(
            RemoveLabel {
                name: label("tide"),
            }
            .into(),
        ));
        round_trips(Open::Request(
            CreateLabel {
                name: label("docs"),
                binding: LabelBinding::Dir("~/docs".into()),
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
                            stop: Stop::Failed,
                            since: UnixMs(23),
                        },
                        content: vec![ContentPart::Text {
                            text: "failed · cargo exited 101".into(),
                        }],
                    },
                },
                ChatRecord {
                    seq: ChatSeq(12),
                    at: UnixMs(30),
                    event: ChatEvent::Label {
                        name: label("roboman"),
                        binding: Some(LabelBinding::Swarm(agent)),
                    },
                },
                ChatRecord {
                    seq: ChatSeq(13),
                    at: UnixMs(31),
                    event: ChatEvent::LabelRenamed {
                        from: label("tide"),
                        to: label("org/tide"),
                    },
                },
                ChatRecord {
                    seq: ChatSeq(14),
                    at: UnixMs(32),
                    event: ChatEvent::Tagged {
                        thread: MessageId(ChatSeq(4)),
                        labels: vec![label("roboman"), label("org/tide")],
                    },
                },
            ],
        });
        round_trips(Open::Request(
            Post {
                client_id: 7,
                parent: MessageId(ChatSeq(2)),
                settles: Some(rho_agent_types::MessageVersion {
                    message: MessageId(ChatSeq(4)),
                    version: ChatSeq(8),
                }),
                labels: vec![label("roboman")],
                content: vec![ContentPart::Text {
                    text: "reply".into(),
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
                cause: MockCause::Script { nth: 2 },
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
