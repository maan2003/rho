//! Whose voice a message in a thread is in. The project speaks with one
//! voice: a message has a name line only when it is a third voice (one
//! agent to another), or when several agents each hold a live message
//! (`chat.the last message stays live`), so two open asks do not read as
//! one.

use std::collections::{BTreeSet, HashMap};

use rho_agent_types::{Address as Party, AgentId, Message, MessageId, Revision, Voice};

/// The live messages (`chat.the last message stays live`), each with its
/// agent: one an agent sent since the user's last message, and did not
/// take back.
pub fn live_messages<'a>(
    messages: impl Iterator<Item = &'a Message>,
) -> std::collections::BTreeMap<MessageId, AgentId> {
    let mut live = std::collections::BTreeMap::new();
    for message in messages.filter(|message| message.voice == Voice::Message) {
        match message.from {
            Party::User => live.clear(),
            Party::Agent(agent)
                if !matches!(
                    message.revision,
                    Revision::Deleted | Revision::TakenBack { .. }
                ) =>
            {
                live.insert(message.id, agent);
            }
            _ => {}
        }
    }
    live
}

/// The agents with a live message.
#[cfg(test)]
pub(crate) fn live_writers<'a>(messages: impl Iterator<Item = &'a Message>) -> BTreeSet<AgentId> {
    live_messages(messages).into_values().collect()
}

/// The quiet name line above each message that has one, by message. The
/// project speaks with one voice, so a message of its own has none, with
/// one exception: while more than one agent holds a live message, each of
/// those live messages, and only those, carries its agent's `tag`, as
/// two open asks would otherwise read as one. A message from an agent to
/// another is a third voice and is `named`.
pub fn voices(
    order: &[&Message],
    tag: impl Fn(AgentId) -> String,
    named: impl Fn(AgentId) -> String,
) -> HashMap<MessageId, String> {
    let live = live_messages(order.iter().copied());
    let several = live.values().collect::<BTreeSet<_>>().len() > 1;
    let mut voices = HashMap::new();
    for message in order {
        let voice = match (message.from, message.voice) {
            (Party::Agent(agent), Voice::ToAgent(_)) => named(agent),
            (Party::Agent(agent), Voice::Message) if several && live.contains_key(&message.id) => {
                tag(agent)
            }
            _ => continue,
        };
        voices.insert(message.id, voice);
    }
    voices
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
                .map(|(seq, message)| Message {
                    id: MessageId(ChatSeq(seq)),
                    ..message.clone()
                })
                .collect();
            live_writers(numbered.iter())
                .into_iter()
                .collect::<Vec<_>>()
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
        let order: Vec<_> = history.iter().collect();
        let tag = |agent: AgentId| short_tag(&agent.encoded());
        let named_lines = voices(&order, tag, |agent| format!("named {}", tag(agent)));
        let mut named: Vec<_> = named_lines.keys().map(|id| id.0.0).collect();
        named.sort();
        assert_eq!(
            named,
            [6, 7, 8],
            "messages before the user's reply are the project's"
        );
        assert_eq!(named_lines[&MessageId(ChatSeq(7))], tag(b));

        let alone = [
            said(5, Party::User),
            said(6, Party::Agent(a)),
            said(8, Party::Agent(a)),
        ];
        let order: Vec<_> = alone.iter().collect();
        assert!(
            voices_of(&order).is_empty(),
            "one live agent speaks as the project"
        );

        let id = a.encoded();
        assert_eq!(short_tag(&id), format!("eng-{}", &id[..4]));
        assert_ne!(short_tag(&id), id);

        fn voices_of(order: &[&Message]) -> HashMap<MessageId, String> {
            voices(order, |agent| agent.encoded(), |agent| agent.encoded())
        }
    }
}
