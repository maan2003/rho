//! Whose voice a message in a thread is in. The project speaks with one
//! voice: a message has a name line only when it is a third voice (one
//! agent to another), or when several agents each hold a live message
//! (`chat.the last message stays live`), so two open asks do not read as
//! one.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use rho_agent_types::{Address as Party, AgentId, Message, MessageId, Revision, Voice};

/// What whose voice a message is in turns on: who sent it, how, and
/// whether its words still hold a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Said {
    pub id: MessageId,
    pub from: Party,
    pub voice: Voice,
    /// Deleted or taken back.
    pub gone: bool,
}

impl Said {
    pub fn of(message: &Message) -> Self {
        Said {
            id: message.id,
            from: message.from,
            voice: message.voice,
            gone: matches!(
                message.revision,
                Revision::Deleted | Revision::TakenBack { .. }
            ),
        }
    }
}

/// The name line above a message that has one ([`Voices`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Voiced {
    /// One of several agents' live messages: the agent's tag.
    Tagged(AgentId),
    /// One agent's words to another, a third voice: the agent's name.
    Named(AgentId),
}

/// The live messages of `order` (`chat.the last message stays live`),
/// by position, each with its agent: one an agent sent since the user's
/// last message, and did not take back.
#[cfg(test)]
fn live(order: &[Said]) -> impl Iterator<Item = (usize, AgentId)> + '_ {
    let since = order
        .iter()
        .rposition(|said| said.voice == Voice::Message && said.from == Party::User)
        .map_or(0, |at| at + 1);
    order
        .iter()
        .enumerate()
        .skip(since)
        .filter_map(|(at, said)| match said.from {
            Party::Agent(agent) if said.voice == Voice::Message && !said.gone => Some((at, agent)),
            _ => None,
        })
}

/// The agents with a live message.
#[cfg(test)]
pub(crate) fn live_writers(order: &[Said]) -> std::collections::BTreeSet<AgentId> {
    live(order).map(|(_, agent)| agent).collect()
}

/// The name line above each message of `order`, in reading order, by
/// position, read over the whole order: what [`Voices`] keeps.
#[cfg(test)]
pub(crate) fn voices(order: &[Said]) -> impl Iterator<Item = Option<Voiced>> + '_ {
    let mut writers = live(order).map(|(_, agent)| agent);
    let several = writers
        .next()
        .is_some_and(|first| writers.any(|other| other != first));
    let mut live = live(order).map(|(at, _)| at).peekable();
    order.iter().enumerate().map(move |(at, said)| {
        let is_live = live.next_if_eq(&at).is_some();
        match (said.from, said.voice) {
            (Party::Agent(agent), Voice::ToAgent(_)) => Some(Voiced::Named(agent)),
            (Party::Agent(agent), Voice::Message) if several && is_live => {
                Some(Voiced::Tagged(agent))
            }
            _ => None,
        }
    })
}

/// Whose voice each message of an order is in. The project speaks with
/// one voice, so a message of its own has no name line, with one
/// exception: while more than one agent holds a live message, one sent
/// since the user's last message and not taken back
/// (`chat.the last message stays live`), each of those live messages, and
/// only those, carries its agent's tag, as two open asks would otherwise
/// read as one. A message from an agent to another is a third voice and
/// is named.
///
/// It is kept as the order changes, so a change reads again only the
/// messages whose voice it can move. `P` is a message's place in the
/// order.
#[derive(Clone, Debug)]
pub struct Voices<P> {
    /// The places of the user's messages.
    users: BTreeSet<P>,
    /// The places of each agent's messages that are live when they come
    /// after the user's last.
    agents: BTreeMap<AgentId, BTreeSet<P>>,
}

impl<P> Default for Voices<P> {
    fn default() -> Self {
        Voices {
            users: BTreeSet::new(),
            agents: BTreeMap::new(),
        }
    }
}

impl<P: Ord + Clone> Voices<P> {
    /// Adds the message `said` at `place`, or takes it away.
    pub fn put(&mut self, place: P, said: &Said, add: bool) {
        fn put<P: Ord>(places: &mut BTreeSet<P>, place: P, add: bool) {
            match add {
                true => places.insert(place),
                false => places.remove(&place),
            };
        }
        match said.from {
            Party::User if said.voice == Voice::Message => put(&mut self.users, place, add),
            Party::Agent(agent) if said.voice == Voice::Message && !said.gone => {
                let places = self.agents.entry(agent).or_default();
                put(places, place, add);
                if places.is_empty() {
                    self.agents.remove(&agent);
                }
            }
            _ => {}
        }
    }

    /// The place of the user's last message: the live ones are after it.
    pub fn since(&self) -> Option<&P> {
        self.users.last()
    }

    /// Whether more than one agent holds a live message.
    pub fn several(&self) -> bool {
        self.agents
            .values()
            .filter(|places| self.live_in(places).next().is_some())
            .nth(1)
            .is_some()
    }

    fn live_in<'a>(&'a self, places: &'a BTreeSet<P>) -> impl Iterator<Item = &'a P> + 'a {
        let after = match self.since() {
            Some(since) => (Bound::Excluded(since), Bound::Unbounded),
            None => (Bound::Unbounded, Bound::Unbounded),
        };
        places.range::<P, _>(after)
    }

    /// The places of the messages that hold a live place, or would after
    /// `from`: those a change of the user's last message or of how many
    /// agents speak can move.
    pub fn live_after(&self, from: Option<&P>) -> Vec<P> {
        let after = match from {
            Some(from) => (Bound::Excluded(from), Bound::Unbounded),
            None => (Bound::Unbounded, Bound::Unbounded),
        };
        self.agents
            .values()
            .flat_map(|places| places.range::<P, _>(after))
            .cloned()
            .collect()
    }

    /// The name line above the message `said` at `place`, given whether
    /// several agents speak ([`Self::several`]).
    pub fn voiced(&self, several: bool, place: &P, said: &Said) -> Option<Voiced> {
        match (said.from, said.voice) {
            (Party::Agent(agent), Voice::ToAgent(_)) => Some(Voiced::Named(agent)),
            (Party::Agent(agent), Voice::Message)
                if several && !said.gone && self.since().is_none_or(|since| place > since) =>
            {
                Some(Voiced::Tagged(agent))
            }
            _ => None,
        }
    }
}

/// The short form the agents system gives an agent it knows nothing more
/// of: the default prefix and the first four characters of its id.
pub fn short_tag(id: &str) -> String {
    let end = id
        .char_indices()
        .nth(4)
        .map_or(id.len(), |(index, _)| index);
    format!("eng-{}", &id[..end])
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{ChatSeq, ContentPart, UnixMs};

    use super::*;

    fn mail(from: Party, revision: Revision, text: &str) -> Message {
        Message {
            id: MessageId(ChatSeq(13)),
            parent: None,
            retry_of: None,
            thread_reply: None,
            at: UnixMs(1_760_000_000_000),
            from,
            voice: Voice::Message,
            content: vec![ContentPart::Text {
                text: text.to_owned(),
            }],
            revision,
        }
    }

    /// `chat.the last message stays live`: an agent holds a live message
    /// from its message since the user's last one, until it is deleted or
    /// taken back; a flash never holds one.
    #[test]
    fn only_messages_since_the_users_last_are_live() {
        let domain = rho_agent_types::AgentIdDomain(0);
        let a = AgentId::from_counter(1, &domain).unwrap();
        let b = AgentId::from_counter(2, &domain).unwrap();
        let said = |from: Party| mail(from, Revision::Original, "words");
        let flash = |agent| Message {
            voice: Voice::Flash,
            ..said(Party::Agent(agent))
        };
        let taken_back = |agent| {
            mail(
                Party::Agent(agent),
                Revision::TakenBack {
                    seq: ChatSeq(9),
                    at: UnixMs(9),
                },
                "words",
            )
        };
        let live = |messages: &[Message]| {
            let numbered: Vec<_> = (1..)
                .zip(messages)
                .map(|(seq, message)| {
                    Said::of(&Message {
                        id: MessageId(ChatSeq(seq)),
                        ..message.clone()
                    })
                })
                .collect();
            live_writers(&numbered).into_iter().collect::<Vec<_>>()
        };
        assert_eq!(
            live(&[
                said(Party::Agent(a)),
                said(Party::User),
                said(Party::Agent(b)),
                said(Party::Agent(a)),
            ]),
            [a, b]
        );
        assert_eq!(
            live(&[
                said(Party::Agent(a)),
                said(Party::Agent(b)),
                said(Party::User),
                flash(b),
            ]),
            Vec::<AgentId>::new(),
            "the user's reply answered both, and a flash is no message"
        );
        assert_eq!(
            live(&[said(Party::Agent(a)), taken_back(b)]),
            [a],
            "words taken back hold no place"
        );
    }

    #[test]
    fn only_live_messages_of_several_agents_are_named() {
        let domain = rho_agent_types::AgentIdDomain(0);
        let a = AgentId::from_counter(1, &domain).unwrap();
        let b = AgentId::from_counter(2, &domain).unwrap();
        let said = |seq, from: Party| Message {
            id: MessageId(ChatSeq(seq)),
            ..mail(from, Revision::Original, "words")
        };
        let history = [
            said(3, Party::Agent(a)),
            said(4, Party::Agent(b)),
            said(5, Party::User),
            said(6, Party::Agent(a)),
            said(7, Party::Agent(b)),
            said(8, Party::Agent(a)),
        ];
        assert_eq!(
            voices_of(&history),
            [
                (6, Voiced::Tagged(a)),
                (7, Voiced::Tagged(b)),
                (8, Voiced::Tagged(a))
            ],
            "messages before the user's reply are the project's"
        );

        let alone = [
            said(5, Party::User),
            said(6, Party::Agent(a)),
            said(8, Party::Agent(a)),
        ];
        assert!(
            voices_of(&alone).is_empty(),
            "one live agent speaks as the project"
        );

        // A third voice is named wherever it is, live or not; an agent
        // with a message taken back holds no live one.
        let to_b = Message {
            voice: Voice::ToAgent(b),
            ..said(4, Party::Agent(a))
        };
        let taken_back = Message {
            revision: Revision::TakenBack {
                seq: ChatSeq(9),
                at: UnixMs(9),
            },
            ..said(7, Party::Agent(b))
        };
        assert_eq!(
            voices_of(&[
                said(3, Party::User),
                to_b,
                said(6, Party::Agent(a)),
                taken_back,
            ]),
            [(4, Voiced::Named(a))]
        );

        let id = a.encoded();
        assert_eq!(short_tag(&id), format!("eng-{}", &id[..4]));
        assert_ne!(short_tag(&id), id);

        fn voices_of(messages: &[Message]) -> Vec<(u64, Voiced)> {
            let order: Vec<_> = messages.iter().map(Said::of).collect();
            order
                .iter()
                .zip(voices(&order))
                .filter_map(|(said, voiced)| Some((said.id.0.0, voiced?)))
                .collect()
        }
    }

    /// The voices kept as an order changes are the voices read over the
    /// whole order, after every change: messages coming and going
    /// anywhere, the user's among them, agents' taken back.
    #[test]
    fn kept_voices_are_those_of_the_whole_order() {
        let domain = rho_agent_types::AgentIdDomain(0);
        let agents: Vec<AgentId> = (1..=3)
            .map(|n| AgentId::from_counter(n, &domain).unwrap())
            .collect();
        let mut state = 0x853c_49e6_748f_ea9bu64;
        let mut roll = |sides: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % sides
        };
        for round in 0..200 {
            let mut order: Vec<Said> = Vec::new();
            let mut kept = Voices::default();
            for step in 0..40 {
                let seq = 1 + roll(60);
                let at = order.partition_point(|said| said.id.0.0 < seq);
                let taken = order.get(at).is_some_and(|said| said.id.0.0 == seq);
                if taken {
                    kept.put(order[at].id, &order[at], false);
                    order.remove(at);
                }
                if !taken || roll(2) == 0 {
                    let agent = agents[roll(3) as usize];
                    let said = Said {
                        id: MessageId(ChatSeq(seq)),
                        from: match roll(4) {
                            0 => Party::User,
                            _ => Party::Agent(agent),
                        },
                        voice: match roll(5) {
                            0 => Voice::Flash,
                            1 => Voice::ToAgent(agent),
                            _ => Voice::Message,
                        },
                        gone: roll(6) == 0,
                    };
                    kept.put(said.id, &said, true);
                    order.insert(at, said);
                }
                let several = kept.several();
                let read: Vec<Option<Voiced>> = order
                    .iter()
                    .map(|said| kept.voiced(several, &said.id, said))
                    .collect();
                assert_eq!(
                    read,
                    voices(&order).collect::<Vec<_>>(),
                    "round {round} step {step}"
                );
            }
        }
    }
}
