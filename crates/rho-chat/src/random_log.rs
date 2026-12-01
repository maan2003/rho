//! Random logs for tests: every kind of record, on messages that are
//! there and some that are not.

use rho_agent_types::{
    Address, AgentId, ChatEvent, ChatRecord, ChatSeq, ContentPart, MessageId, MessageVersion,
    ThreadReply, UnixMs, Voice,
};

pub(crate) fn agent(n: u64) -> AgentId {
    AgentId::from_counter(n, &rho_agent_types::AgentIdDomain(0)).unwrap()
}

fn text(words: &str) -> Vec<ContentPart> {
    vec![ContentPart::Text { text: words.into() }]
}

/// A small random source, the same on every run.
pub(crate) struct Dice(pub(crate) u64);

impl Dice {
    pub(crate) fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// A log of every kind of record, on messages that are there and
/// some that are not: posts in every voice, moves, edits, revisions,
/// take-backs, recoveries, deletions, names, the projects old logs hold,
/// labels and tags, and members.
pub(crate) fn random_log(dice: &mut Dice, length: u64) -> Vec<ChatRecord> {
    let mut log = Vec::new();
    for seq in 1..=length {
        // Mostly one of the messages before, sometimes one that is not.
        let some = |dice: &mut Dice| MessageId(ChatSeq(1 + dice.roll(seq + 1)));
        let party = |dice: &mut Dice| agent(1 + dice.roll(3));
        let label = |dice: &mut Dice| {
            rho_agent_types::LabelName::parse(["rho", "tide", "org/reef"][dice.roll(3) as usize])
                .unwrap()
        };
        let event = match dice.roll(19) {
            0..=4 => {
                // Under something before it: a log has no loops.
                let parent = match dice.roll(4) {
                    _ if seq == 1 => None,
                    0 => None,
                    _ => Some(MessageId(ChatSeq(1 + dice.roll(seq - 1)))),
                };
                let from = match dice.roll(4) {
                    0 => Address::User,
                    1 => Address::System {
                        agent: party(dice),
                        stop: rho_agent_types::Stop::Stuck,
                        since: UnixMs(seq),
                    },
                    _ => Address::Agent(party(dice)),
                };
                let voice = match dice.roll(4) {
                    0 => Voice::Flash,
                    1 => Voice::ToAgent(party(dice)),
                    _ => Voice::Message,
                };
                // A user's reply may say how far it read.
                let thread_reply =
                    (from == Address::User && dice.roll(2) == 0).then(|| ThreadReply {
                        settles: (dice.roll(3) != 0).then(|| MessageVersion {
                            message: MessageId(ChatSeq(1 + dice.roll(seq))),
                            version: ChatSeq(dice.roll(seq)),
                        }),
                    });
                ChatEvent::Posted {
                    parent,
                    retry_of: None,
                    thread_reply,
                    from,
                    voice,
                    content: text(&format!("words {seq}\nmore")),
                }
            }
            5 => ChatEvent::Reparented {
                message: some(dice),
                parent: (dice.roll(3) != 0).then(|| some(dice)),
            },
            6 => ChatEvent::Edited {
                message: some(dice),
                content: text(&format!("edited at {seq}")),
            },
            7 => ChatEvent::Revised {
                message: some(dice),
                author: party(dice),
                content: text(&format!("revised at {seq}")),
            },
            8 => ChatEvent::TakenBack {
                message: some(dice),
                version: ChatSeq(dice.roll(seq)),
                author: party(dice),
            },
            9 => ChatEvent::Recovered {
                message: some(dice),
                content: text(&format!("back at {seq}")),
            },
            10 => ChatEvent::Deleted {
                message: some(dice),
            },
            11 => ChatEvent::Named {
                thread: some(dice),
                name: match dice.roll(3) {
                    0 => String::new(),
                    _ => format!("name {seq}\nsecond line"),
                },
            },
            12 => ChatEvent::Project {
                project: rho_agent_types::ProjectId(some(dice)),
                config: rho_agent_types::ProjectConfig {
                    place: rho_agent_types::ProjectPlace("~/src/tide".into()),
                    mode: rho_agent_types::ProjectMode::One,
                    runtime: rho_agent_types::RuntimeLabel::default(),
                },
            },
            13 => match dice.roll(3) {
                0 => ChatEvent::Retired {
                    project: rho_agent_types::ProjectId(some(dice)),
                },
                _ => ChatEvent::Standing {
                    project: rho_agent_types::ProjectId(some(dice)),
                    agent: (dice.roll(3) != 0).then(|| party(dice)),
                },
            },
            14 => ChatEvent::Joined {
                thread: some(dice),
                agent: party(dice),
            },
            15 => ChatEvent::Label {
                name: label(dice),
                binding: match dice.roll(4) {
                    0 => None,
                    1 => Some(rho_agent_types::LabelBinding::Swarm(party(dice))),
                    2 => Some(rho_agent_types::LabelBinding::Repo("~/src/rho".into())),
                    _ => Some(rho_agent_types::LabelBinding::Tag),
                },
            },
            16 => ChatEvent::LabelRenamed {
                from: label(dice),
                to: label(dice),
            },
            17 => ChatEvent::Tagged {
                thread: some(dice),
                labels: (0..dice.roll(4)).map(|_| label(dice)).collect(),
            },
            _ => ChatEvent::Left {
                thread: some(dice),
                agent: party(dice),
            },
        };
        log.push(ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(1000 + seq),
            event,
        });
    }
    log
}
