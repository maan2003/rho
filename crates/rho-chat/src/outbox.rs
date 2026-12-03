//! What the user wrote that no host has taken yet.
//!
//! A message goes in here the moment it is written, under a random id the
//! client picks, and onto disk with it. It leaves when the host has answered
//! and its log contains the message. Until then it is posted again whenever the
//! host comes back: a host logs a `client_id` once, so posting twice is
//! harmless, and words written while the network was down are not lost.
//! A host's messages go one at a time, oldest first, so its mail log holds
//! them in the order they were written.

use std::collections::HashMap;

use rho_agent_types::{
    ContentPart, Directives, EndpointId, LabelName, MessageId, MessageVersion, UnixMs,
};
use senax_encoder::{Decode, Encode};

/// One message in the outbox, by the client id its host logs it under
/// once: what the window names a reply its host refused by, to write it
/// again in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OutgoingId(pub(crate) u64);

/// One message on disk until its host takes it.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Outgoing {
    pub at: UnixMs,
    /// The labels its words name, as its host calls them: the thread
    /// carries them from then on.
    pub labels: Vec<LabelName>,
    pub content: Vec<ContentPart>,
    pub delivery: Delivery,
    #[senax(default)]
    pub state: OutgoingState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub enum OutgoingState {
    #[default]
    Queued,
    /// An answer from the host, not a failure to reach it. The words
    /// remain readable in the thread but do not get retried or settle it.
    Refused { reason: String },
}

/// What the host is asked to do with the words.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Delivery {
    /// Post them in a thread, or under a message as the first words of a
    /// tangent. `settles` is the card seen when the user wrote, which the
    /// reply settles (`deal.a reply settles the card`).
    Mail {
        parent: MessageId,
        settles: Option<MessageVersion>,
    },
    /// Start a thread with them: its opening words, posted as a root, and
    /// the work they start (`agents.a new thread starts the work
    /// automatically`).
    Start { directives: Directives },
    /// Reply in `thread` to the `failed` stop of a start the host refused,
    /// which starts it again with `directives` over the start's.
    Retry {
        thread: MessageId,
        failed_start: MessageId,
        directives: Directives,
    },
}

impl Outgoing {
    /// The message it goes under: its thread for a reply or a retry, the
    /// message a tangent hangs under; none for a start, which is a root.
    pub fn parent(&self) -> Option<MessageId> {
        match &self.delivery {
            Delivery::Mail { parent, .. } => Some(*parent),
            Delivery::Retry { thread, .. } => Some(*thread),
            Delivery::Start { .. } => None,
        }
    }
}

/// What a host said it logged: the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub message: MessageId,
}

/// What the outbox did, for the disk copy to follow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Written, under this id.
    Put(u64, Outgoing),
    /// Taken by its host.
    Gone(u64),
}

/// A host's current delivery, first in flight, then awaiting its log.
enum Sending {
    Posting(u64),
    Logged { client_id: u64, receipt: Receipt },
}

#[derive(Default)]
pub struct Outbox {
    /// By the host each goes to; oldest first.
    waiting: Vec<(EndpointId, u64, Outgoing)>,
    /// One delivery per host. Keep the local row until the arrival of the
    /// matching log entry, even if the request itself has already answered.
    sending: HashMap<EndpointId, Sending>,
}

impl Outbox {
    /// What the last session left unsent, in the order written.
    pub fn load(mut waiting: Vec<(EndpointId, u64, Outgoing)>) -> Self {
        waiting.sort_by_key(|(_, _, outgoing)| outgoing.at);
        Self {
            waiting,
            sending: HashMap::new(),
        }
    }

    /// Moves every queued entry addressed to `old` onto `new` (temporary
    /// pre-PQ -> ML-DSA-65 host migration). Returns whether any entry moved.
    pub(crate) fn migrate_host(&mut self, old: EndpointId, new: EndpointId) -> bool {
        if old == new {
            return false;
        }
        self.sending.remove(&old);
        let mut moved = false;
        for (host, _, _) in &mut self.waiting {
            if *host == old {
                *host = new;
                moved = true;
            }
        }
        moved
    }

    pub(crate) fn keep(
        &mut self,
        endpoint: EndpointId,
        id: u64,
        outgoing: Outgoing,
    ) -> (u64, Kept) {
        self.waiting.push((endpoint, id, outgoing.clone()));
        (id, Kept::Put(id, outgoing))
    }

    /// The host's oldest unsent message, to post now, unless a post is
    /// already on its way.
    pub(crate) fn next(&mut self, endpoint: EndpointId) -> Option<(u64, Outgoing)> {
        if self.sending.contains_key(&endpoint) {
            return None;
        }
        let (_, id, outgoing) = self.waiting.iter().find(|(host, _, outgoing)| {
            *host == endpoint && outgoing.state == OutgoingState::Queued
        })?;
        self.sending.insert(endpoint, Sending::Posting(*id));
        Some((*id, outgoing.clone()))
    }

    pub(crate) fn posted(&mut self, endpoint: EndpointId, receipt: Receipt) {
        let sending = self
            .sending
            .get_mut(&endpoint)
            .expect("a post was in flight");
        let Sending::Posting(client_id) = *sending else {
            unreachable!("one receipt per request")
        };
        *sending = Sending::Logged { client_id, receipt };
    }

    pub(crate) fn receipt(&self, endpoint: EndpointId) -> Option<&Receipt> {
        match self.sending.get(&endpoint)? {
            Sending::Logged { receipt, .. } => Some(receipt),
            Sending::Posting(_) => None,
        }
    }

    /// A posted mail is in the local log: it leaves, with what the host
    /// said of it.
    pub fn answered(&mut self, endpoint: EndpointId) -> Option<(u64, Outgoing, Receipt, Kept)> {
        let Sending::Logged { client_id, receipt } = self.sending.remove(&endpoint)? else {
            return None;
        };
        let at = self
            .waiting
            .iter()
            .position(|(host, id, _)| *host == endpoint && *id == client_id)?;
        let (_, id, outgoing) = self.waiting.remove(at);
        Some((id, outgoing, receipt, Kept::Gone(id)))
    }

    /// The host refused the message in flight. It stays, marked, and is
    /// not posted again.
    pub(crate) fn refuse(&mut self, endpoint: EndpointId, reason: String) -> (u64, Kept) {
        let Some(Sending::Posting(id)) = self.sending.remove(&endpoint) else {
            unreachable!("a refused message was in flight")
        };
        let (_, _, outgoing) = self
            .waiting
            .iter_mut()
            .find(|(host, client_id, _)| *host == endpoint && *client_id == id)
            .expect("the in-flight message is still in the outbox");
        outgoing.state = OutgoingState::Refused { reason };
        (id, Kept::Put(id, outgoing.clone()))
    }

    /// Takes a refused message out, for the user to write it again, or
    /// the unsent thread it came from to hold its words again.
    pub(crate) fn withdraw_refused(&mut self, id: u64) -> Option<(EndpointId, Kept)> {
        let at = self.waiting.iter().position(|(_, client_id, outgoing)| {
            *client_id == id && matches!(outgoing.state, OutgoingState::Refused { .. })
        })?;
        let (host, id, _) = self.waiting.remove(at);
        Some((host, Kept::Gone(id)))
    }

    /// Takes a message out that is waiting for its host, not on its way:
    /// `discard thread` on a queued start. A post in flight may be logged
    /// already, so it stays.
    pub(crate) fn withdraw_queued(&mut self, id: u64) -> Option<(EndpointId, Kept)> {
        let at = self
            .waiting
            .iter()
            .position(|(host, client_id, outgoing)| {
                *client_id == id
                    && outgoing.state == OutgoingState::Queued
                    && !self.sending.get(host).is_some_and(|sending| match sending {
                        Sending::Posting(posting) => *posting == id,
                        Sending::Logged { client_id, .. } => *client_id == id,
                    })
            })?;
        let (host, id, _) = self.waiting.remove(at);
        Some((host, Kept::Gone(id)))
    }

    /// The newest reply into `parent` on `endpoint` that its host refused,
    /// for the user to write it again.
    pub(crate) fn refused_reply(&self, endpoint: EndpointId, parent: MessageId) -> Option<u64> {
        self.waiting
            .iter()
            .rev()
            .find(|(host, _, outgoing)| {
                *host == endpoint
                    && outgoing.parent() == Some(parent)
                    && matches!(outgoing.state, OutgoingState::Refused { .. })
            })
            .map(|(_, id, _)| *id)
    }

    pub(crate) fn settlements(&self, endpoint: EndpointId) -> impl Iterator<Item = MessageVersion> {
        self.waiting.iter().filter_map(move |(host, _, outgoing)| {
            if *host != endpoint || outgoing.state != OutgoingState::Queued {
                return None;
            }
            match outgoing.delivery {
                Delivery::Mail { settles, .. } => settles,
                Delivery::Retry { failed_start, .. } => Some(MessageVersion {
                    message: failed_start,
                    version: failed_start.0,
                }),
                Delivery::Start { .. } => None,
            }
        })
    }

    /// The post failed; the message waits for the next try.
    pub fn failed(&mut self, endpoint: EndpointId) {
        self.sending.remove(&endpoint);
    }

    /// The still-local mail under one parent on one host, oldest first.
    pub fn local_under(
        &self,
        endpoint: EndpointId,
        parent: Option<MessageId>,
    ) -> Vec<(OutgoingId, &Outgoing)> {
        self.waiting
            .iter()
            .filter(|(host, _, outgoing)| *host == endpoint && outgoing.parent() == parent)
            .map(|(_, id, outgoing)| (OutgoingId(*id), outgoing))
            .collect()
    }

    /// The message with this client id, wherever it goes.
    pub(crate) fn get(&self, id: u64) -> Option<(EndpointId, &Outgoing)> {
        self.waiting
            .iter()
            .find(|(_, client_id, _)| *client_id == id)
            .map(|(host, _, outgoing)| (*host, outgoing))
    }

    /// Every host with something unsent.
    pub fn hosts(&self) -> Vec<EndpointId> {
        let mut hosts = Vec::new();
        for (host, _, outgoing) in &self.waiting {
            if outgoing.state == OutgoingState::Queued && !hosts.contains(host) {
                hosts.push(*host);
            }
        }
        hosts
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{ChatSeq, RuntimeLabel};

    use super::*;

    fn text(text: &str) -> Vec<ContentPart> {
        vec![ContentPart::Text { text: text.into() }]
    }

    fn mail(parent: MessageId, settles: Option<MessageVersion>) -> Delivery {
        Delivery::Mail { parent, settles }
    }

    fn queued(delivery: Delivery, words: &str) -> Outgoing {
        Outgoing {
            at: UnixMs::now(),
            labels: Vec::new(),
            content: text(words),
            delivery,
            state: OutgoingState::Queued,
        }
    }

    fn start() -> Delivery {
        Delivery::Start {
            directives: Directives::default(),
        }
    }

    fn receipt(message: u64) -> Receipt {
        Receipt {
            message: MessageId(ChatSeq(message)),
        }
    }

    fn texts(outgoing: Vec<(OutgoingId, &Outgoing)>) -> Vec<String> {
        outgoing
            .iter()
            .map(|(_, outgoing)| rho_agent_types::transcript::text_content(&outgoing.content))
            .collect()
    }

    /// A host's messages go one at a time, oldest first: a failed post
    /// goes again under the same id, so the host logs it once, and what is
    /// written while one is on its way waits behind it. Another host is
    /// not held up.
    #[test]
    fn a_hosts_messages_go_one_at_a_time_in_order() {
        let (a, b) = (EndpointId([1; 32]), EndpointId([2; 32]));
        let thread = MessageId(ChatSeq(4));
        let mut outbox = Outbox::default();
        let first = 77;
        let second = 78;
        let settlement = MessageVersion {
            message: MessageId(ChatSeq(7)),
            version: ChatSeq(14),
        };
        let (_, kept) = outbox.keep(a, first, queued(mail(thread, Some(settlement)), "a1"));
        assert!(matches!(kept, Kept::Put(id, _) if id == first));
        outbox.keep(b, 91, queued(start(), "b1"));
        outbox.keep(a, second, queued(mail(thread, None), "a2"));
        assert_eq!(outbox.hosts(), [a, b]);

        let (id, to_a) = outbox.next(a).expect("a post");
        assert_eq!((id, to_a.delivery), (first, mail(thread, Some(settlement))));
        assert!(outbox.next(a).is_none(), "one post at a time");
        let (_, to_b) = outbox.next(b).expect("a post");
        assert_eq!((to_b.parent(), to_b.delivery), (None, start()));

        outbox.failed(a);
        assert_eq!(
            outbox.next(a).map(|(id, post)| (id, post.delivery)),
            Some((first, mail(thread, Some(settlement)))),
            "posted again under the same id with the same card observation"
        );
        assert!(outbox.answered(a).is_none(), "no receipt yet");
        outbox.next(a);
        outbox.posted(a, receipt(9));
        assert_eq!(outbox.receipt(a), Some(&receipt(9)));
        let (id, outgoing, said, kept) = outbox.answered(a).unwrap();
        assert_eq!((id, said, kept), (first, receipt(9), Kept::Gone(first)));
        assert_eq!(
            rho_agent_types::transcript::text_content(&outgoing.content),
            "a1"
        );
        assert_eq!(texts(outbox.local_under(a, Some(thread))), ["a2"]);
        assert!(
            outbox.local_under(b, Some(thread)).is_empty(),
            "the thread of a's host"
        );
        assert_eq!(texts(outbox.local_under(b, None)), ["b1"]);
        assert_eq!(outbox.next(a).map(|(id, _)| id), Some(second));
        outbox.posted(a, receipt(10));
        outbox.answered(a);
        assert!(outbox.local_under(a, Some(thread)).is_empty());
        assert!(outbox.next(a).is_none());
        assert_eq!(outbox.hosts(), [b]);
        outbox.posted(b, receipt(3));
        assert!(outbox.answered(b).is_some());
        assert!(outbox.answered(b).is_none(), "nothing more was on its way");
    }

    /// A start keeps its labels and directives when it goes again; once
    /// the host refuses it, it is never posted again and later mail goes.
    /// A queued reply settles what it saw, a retry its failed start, and a
    /// start nothing.
    #[test]
    fn a_start_keeps_its_directives_when_resent_and_a_refusal_does_not_block_later_mail() {
        let host = EndpointId([2; 32]);
        let directives = Directives {
            repo: Some("git@github.com:org/tide.git".into()),
            dir: None,
            model: Some(RuntimeLabel::parse("sol-high").unwrap()),
        };
        let outgoing = Outgoing {
            labels: vec![LabelName::parse("roboman").unwrap()],
            ..queued(
                Delivery::Start {
                    directives: directives.clone(),
                },
                "audit retries",
            )
        };
        let bytes = senax_encoder::encode(&outgoing).unwrap();
        let saved = senax_encoder::decode::<Outgoing>(&mut bytes.as_ref()).unwrap();
        assert_eq!(saved, outgoing);
        let mut outbox = Outbox::load(vec![(host, 31, saved)]);
        let failed = MessageId(ChatSeq(5));
        let (next, _) = outbox.keep(
            host,
            71,
            queued(
                Delivery::Retry {
                    thread: MessageId(ChatSeq(4)),
                    failed_start: failed,
                    directives: Directives::default(),
                },
                "again",
            ),
        );
        for _ in 0..2 {
            assert_eq!(
                outbox
                    .next(host)
                    .map(|(id, outgoing)| (id, outgoing.delivery, outgoing.labels)),
                Some((
                    31,
                    Delivery::Start {
                        directives: directives.clone()
                    },
                    outgoing.labels.clone()
                )),
            );
            outbox.failed(host); // No definite answer keeps the same request.
        }
        outbox.next(host).unwrap();
        assert_eq!(outbox.refuse(host, "no".into()).0, 31);
        assert_eq!(
            outbox.settlements(host).collect::<Vec<_>>(),
            [MessageVersion {
                message: failed,
                version: failed.0
            }]
        );
        assert_eq!(outbox.next(host).map(|(id, _)| id), Some(next));
        assert_eq!(outbox.withdraw_refused(31), Some((host, Kept::Gone(31))));
        assert_eq!(outbox.withdraw_refused(31), None);
    }

    #[test]
    fn what_was_left_unsent_goes_in_the_order_written() {
        let outgoing = |at: u64, text: &str| Outgoing {
            at: UnixMs(at),
            ..queued(start(), text)
        };
        let mut outbox = Outbox::load(vec![
            (EndpointId([1; 32]), 32, outgoing(2, "second")),
            (EndpointId([1; 32]), 31, outgoing(1, "first")),
        ]);
        assert_eq!(outbox.next(EndpointId([1; 32])).map(|(id, _)| id), Some(31));
        outbox.posted(EndpointId([1; 32]), receipt(1));
        outbox.answered(EndpointId([1; 32]));
        assert_eq!(outbox.next(EndpointId([1; 32])).map(|(id, _)| id), Some(32));
    }
}
