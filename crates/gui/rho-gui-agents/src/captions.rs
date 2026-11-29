//! The words the steps read from the directory and the mail: who an
//! agent is, who handed a message over and when, and what a write said.
//! The blocks name what they need ([`Named`]), and the captions are read
//! for that alone ([`Said`]). Mail and directory changes come often, and
//! most change no caption: a caption is made again only when what it is
//! read from moved ([`SaidFrom`]).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use rho_agent_types::{Address, AgentId, ChatSeq, EndpointId, MessageId, Revision, UnixMs};
use rho_agents_client::address::Scope;
use rho_agents_client::state::UiBlock;

use crate::lines::Captions;
use crate::naming::Names;

/// A write a transcript names: the mail, and the version it wrote.
type Write = (MessageId, Option<ChatSeq>);

/// What the blocks name from the directory and the mail: the agents
/// they head steps with, and the messages handed over or written.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Named {
    agents: HashSet<AgentId>,
    delivered: HashSet<MessageId>,
    writes: HashSet<Write>,
}

pub(crate) fn named(blocks: &[Arc<UiBlock>]) -> Named {
    let mut named = Named::default();
    for block in blocks {
        match &**block {
            UiBlock::AgentHeading { agent } => {
                named.agents.insert(*agent);
            }
            UiBlock::MessageDraft { from, .. } => {
                named.agents.insert(*from);
            }
            UiBlock::Delivered { message, .. } => {
                named.delivered.insert(*message);
            }
            UiBlock::MailWritten { message, version } => {
                named.writes.insert((*message, *version));
            }
            _ => {}
        }
    }
    named
}

/// The captions for what the blocks name ([`Named`]): mail that changes
/// none of them reads no step again. A part none of whose captions moved
/// is the `Rc` it was.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Said {
    agents: Rc<HashMap<AgentId, String>>,
    delivered: Rc<HashMap<MessageId, Rc<str>>>,
    /// `None` for a write whose words the mail no longer has.
    written: Rc<HashMap<Write, Option<Rc<str>>>>,
}

/// What the captions were last read from.
#[derive(Default)]
pub(crate) struct SaidFrom {
    /// What the blocks named.
    named: Option<Rc<Named>>,
    /// The lead's log, and how far it had been told.
    log: Option<(EndpointId, ChatSeq)>,
    /// Who handed each message over, and when.
    sent: HashMap<MessageId, (Address, UnixMs)>,
    /// What each agent that handed a message over is called.
    labels: HashMap<AgentId, String>,
    /// Each written mail's revision, as the log had it.
    revisions: HashMap<Write, Option<Revision>>,
}

/// The captions of `scope`'s blocks, `named`, made again only where what
/// they were read from moved since `was` ([`SaidFrom`]).
pub(crate) fn said(
    names: &Names,
    scope: Scope,
    named: &Rc<Named>,
    was: &Said,
    from: &mut SaidFrom,
) -> Said {
    let Some((lead, _)) = names.map.scope_agents(scope) else {
        *from = SaidFrom::default();
        return Said::default();
    };
    let agents: HashMap<_, _> = named
        .agents
        .iter()
        .map(|agent| (*agent, names.work_name(*agent).agent()))
        .collect();
    let agents = match agents == *was.agents {
        true => was.agents.clone(),
        false => Rc::new(agents),
    };
    let log = names
        .mail
        .zip(names.endpoint(lead))
        .and_then(|(mail, endpoint)| Some((mail, endpoint, mail.chat(endpoint)?)));
    let read_at = log.map(|(_, endpoint, chat)| (endpoint, chat.head));
    let same = read_at == from.log
        && from
            .named
            .as_ref()
            .is_some_and(|was| Rc::ptr_eq(was, named));
    let mut relabelled = HashSet::new();
    for (agent, label) in &mut from.labels {
        let now = names.map.agent_display_label(*agent);
        if now != *label {
            *label = now;
            relabelled.insert(*agent);
        }
    }
    let delivered = match log {
        _ if same && relabelled.is_empty() => was.delivered.clone(),
        None => Rc::default(),
        Some((_, _, chat)) => Rc::new(delivered(
            &named.delivered,
            |message| chat.message(message).map(|mail| (mail.from, mail.at)),
            |agent| names.map.agent_display_label(agent),
            &relabelled,
            &was.delivered,
            from,
        )),
    };
    let written = match log {
        _ if same => was.written.clone(),
        None => Rc::default(),
        Some((mail, endpoint, chat)) => Rc::new(written(
            &named.writes,
            |message| chat.message(message).map(|mail| mail.revision),
            &was.written,
            &mut from.revisions,
            |fresh| {
                mail.written_mail(endpoint, fresh)
                    .into_iter()
                    .map(|(write, words)| (write, words.caption()))
                    .collect()
            },
        )),
    };
    from.named = Some(named.clone());
    from.log = read_at;
    Said {
        agents,
        delivered,
        written,
    }
}

/// Who handed each of `messages` over and when, `you · 12:22`: a caption
/// is made again only for a message not handed over as it was, or by an
/// agent `relabelled` since.
fn delivered(
    messages: &HashSet<MessageId>,
    sent: impl Fn(MessageId) -> Option<(Address, UnixMs)>,
    label: impl Fn(AgentId) -> String,
    relabelled: &HashSet<AgentId>,
    was: &HashMap<MessageId, Rc<str>>,
    from: &mut SaidFrom,
) -> HashMap<MessageId, Rc<str>> {
    let mut now = HashMap::with_capacity(messages.len());
    let captions = messages
        .iter()
        .filter_map(|message| {
            let (sender, at) = sent(*message)?;
            now.insert(*message, (sender, at));
            let kept = from.sent.get(message) == Some(&(sender, at))
                && !matches!(sender, Address::Agent(agent) if relabelled.contains(&agent));
            let caption = match was.get(message) {
                Some(caption) if kept => caption.clone(),
                _ => {
                    let who = match sender {
                        Address::User => "you".to_owned(),
                        Address::Agent(agent) => from
                            .labels
                            .entry(agent)
                            .or_insert_with(|| label(agent))
                            .clone(),
                        Address::System { .. } | Address::StartFailed => "the project".to_owned(),
                    };
                    Rc::from(format!("{who} · {}", crate::clock(at)))
                }
            };
            Some((*message, caption))
        })
        .collect();
    from.sent = now;
    captions
}

/// What each of `writes` said: a write is read again, by `fetch`, only
/// when its mail's revision moved since it was read.
fn written(
    writes: &HashSet<Write>,
    revision: impl Fn(MessageId) -> Option<Revision>,
    was: &HashMap<Write, Option<Rc<str>>>,
    revisions: &mut HashMap<Write, Option<Revision>>,
    fetch: impl FnOnce(&HashSet<Write>) -> HashMap<Write, String>,
) -> HashMap<Write, Option<Rc<str>>> {
    let mut now = HashMap::with_capacity(writes.len());
    let mut captions = HashMap::with_capacity(writes.len());
    let mut fresh = HashSet::new();
    for write in writes {
        let revision = revision(write.0);
        match was.get(write) {
            Some(caption) if revisions.get(write) == Some(&revision) => {
                captions.insert(*write, caption.clone());
            }
            _ => {
                fresh.insert(*write);
            }
        }
        now.insert(*write, revision);
    }
    if !fresh.is_empty() {
        let mut fetched = fetch(&fresh);
        for write in fresh {
            captions.insert(write, fetched.remove(&write).map(Rc::from));
        }
    }
    *revisions = now;
    captions
}

impl Captions for Said {
    fn agent(&self, agent: AgentId) -> String {
        self.agents
            .get(&agent)
            .expect("the captions name every agent the blocks do")
            .clone()
    }

    fn delivery(&self, message: MessageId) -> Option<String> {
        self.delivered
            .get(&message)
            .map(|caption| caption.to_string())
    }

    fn write(&self, message: MessageId, version: Option<ChatSeq>) -> Option<String> {
        self.written
            .get(&(message, version))
            .cloned()
            .flatten()
            .map(|caption| caption.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use rho_agent_types::AgentIdDomain;

    use super::*;
    use crate::lines;

    /// Answers every caption, noting what it was asked for.
    #[derive(Default)]
    struct Asked {
        agents: RefCell<HashSet<AgentId>>,
        delivered: RefCell<HashSet<MessageId>>,
        writes: RefCell<HashSet<(MessageId, Option<ChatSeq>)>>,
    }

    impl Captions for Asked {
        fn agent(&self, agent: AgentId) -> String {
            self.agents.borrow_mut().insert(agent);
            "an agent".to_owned()
        }
        fn delivery(&self, message: MessageId) -> Option<String> {
            self.delivered.borrow_mut().insert(message);
            None
        }
        fn write(&self, message: MessageId, version: Option<ChatSeq>) -> Option<String> {
            self.writes.borrow_mut().insert((message, version));
            None
        }
    }

    /// The captions are read for what the blocks name alone, so the
    /// blocks name every agent and message the steps ask a caption of.
    #[test]
    fn the_blocks_name_all_the_steps_caption() {
        let agent = |n| AgentId::from_counter(n, &AgentIdDomain(0)).unwrap();
        let message = |n| MessageId(ChatSeq(n));
        let blocks = [
            UiBlock::AgentHeading { agent: agent(1) },
            UiBlock::MessageDraft {
                from: agent(2),
                text: "drafting".to_owned(),
            },
            UiBlock::Delivered {
                message: message(3),
                text: "handed over".to_owned(),
            },
            UiBlock::MailWritten {
                message: message(4),
                version: Some(ChatSeq(5)),
            },
            UiBlock::UserMessage {
                text: "names nothing".to_owned(),
            },
        ]
        .map(Arc::new);
        let asked = Asked::default();
        lines::steps(&blocks, 0, &asked);
        let named = named(&blocks);
        assert_eq!(*asked.agents.borrow(), named.agents);
        assert_eq!(*asked.delivered.borrow(), named.delivered);
        assert_eq!(*asked.writes.borrow(), named.writes);
        assert_eq!(named.agents.len(), 2);
    }

    /// A write is fetched again only when its mail's revision moved: the
    /// rest keep their captions, a write with no words left among them,
    /// and a write named anew is fetched alone.
    #[test]
    fn a_write_is_read_again_only_when_its_mail_moved_on() {
        let message = |n| MessageId(ChatSeq(n));
        let (a, b, gone) = (
            (message(1), None),
            (message(2), Some(ChatSeq(2))),
            (message(3), None),
        );
        let writes: HashSet<Write> = [a, b, gone].into();
        let revisions_of = RefCell::new(HashMap::from([
            (message(1), Revision::Original),
            (message(2), Revision::Original),
            (message(3), Revision::Deleted),
        ]));
        let revision = |message| revisions_of.borrow().get(&message).copied();
        let fetched = RefCell::new(Vec::<HashSet<Write>>::new());
        let fetch = |fresh: &HashSet<Write>| {
            fetched.borrow_mut().push(fresh.clone());
            fresh
                .iter()
                .filter(|write| **write != gone)
                .map(|write| (*write, format!("words of {}", write.0.0.0)))
                .collect()
        };
        let mut revisions = HashMap::new();
        let first = written(&writes, revision, &HashMap::new(), &mut revisions, fetch);
        assert_eq!(fetched.borrow().last(), Some(&writes));
        assert_eq!(first[&gone], None);

        let again = written(&writes, revision, &first, &mut revisions, fetch);
        assert_eq!(fetched.borrow().len(), 1, "nothing moved, nothing fetched");
        assert!(Rc::ptr_eq(
            again[&a].as_ref().unwrap(),
            first[&a].as_ref().unwrap()
        ));
        assert_eq!(again[&gone], None);

        revisions_of.borrow_mut().insert(
            message(2),
            Revision::Edited {
                seq: ChatSeq(9),
                at: UnixMs(9),
            },
        );
        let new = (message(4), None);
        revisions_of
            .borrow_mut()
            .insert(message(4), Revision::Original);
        let more: HashSet<Write> = [a, b, gone, new].into();
        let third = written(&more, revision, &again, &mut revisions, fetch);
        assert_eq!(fetched.borrow().last(), Some(&HashSet::from([b, new])));
        assert!(Rc::ptr_eq(
            third[&a].as_ref().unwrap(),
            first[&a].as_ref().unwrap()
        ));
        assert_eq!(third[&new].as_deref(), Some("words of 4"));
        assert_eq!(third.len(), 4);
    }

    /// A delivery's caption is made again only for a message handed over
    /// anew or by an agent called something else since; a sender's name is
    /// looked up once for all its messages.
    #[test]
    fn a_delivery_is_captioned_again_only_when_its_sender_is_renamed() {
        let agent = |n| AgentId::from_counter(n, &AgentIdDomain(0)).unwrap();
        let message = |n| MessageId(ChatSeq(n));
        let sent = HashMap::from([
            (message(1), (Address::Agent(agent(1)), UnixMs(0))),
            (message(2), (Address::Agent(agent(1)), UnixMs(0))),
            (message(3), (Address::Agent(agent(2)), UnixMs(0))),
            (message(4), (Address::User, UnixMs(0))),
        ]);
        let messages: HashSet<_> = sent.keys().copied().collect();
        let names = RefCell::new(HashMap::from([(agent(1), "reef"), (agent(2), "chart")]));
        let asked = RefCell::new(0);
        let label = |agent| {
            *asked.borrow_mut() += 1;
            names.borrow()[&agent].to_owned()
        };
        let mut from = SaidFrom::default();
        let none = HashSet::new();
        let first = delivered(
            &messages,
            |m| sent.get(&m).copied(),
            label,
            &none,
            &HashMap::new(),
            &mut from,
        );
        assert_eq!(*asked.borrow(), 2, "once a sender");
        let at = crate::clock(UnixMs(0));
        assert_eq!(&*first[&message(1)], format!("reef · {at}"));
        assert_eq!(&*first[&message(4)], format!("you · {at}"));

        let again = delivered(
            &messages,
            |m| sent.get(&m).copied(),
            label,
            &none,
            &first,
            &mut from,
        );
        assert_eq!(*asked.borrow(), 2);
        for message in &messages {
            assert!(Rc::ptr_eq(&again[message], &first[message]));
        }

        // The first agent renamed: its two messages are captioned again,
        // the rest kept.
        names.borrow_mut().insert(agent(1), "atoll");
        from.labels.insert(agent(1), "atoll".to_owned());
        let renamed = HashSet::from([agent(1)]);
        let third = delivered(
            &messages,
            |m| sent.get(&m).copied(),
            label,
            &renamed,
            &again,
            &mut from,
        );
        assert_eq!(&*third[&message(2)], format!("atoll · {at}"));
        assert!(Rc::ptr_eq(&third[&message(3)], &first[&message(3)]));
        assert!(Rc::ptr_eq(&third[&message(4)], &first[&message(4)]));
        assert_eq!(*asked.borrow(), 2, "the new name was read once, by said");
    }
}
