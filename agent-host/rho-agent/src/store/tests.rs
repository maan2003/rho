//! The store's folds, against a disposable database.

use rho_agent_types::{
    Address, ChatEvent, ChatSeq, ContentPart, LabelBinding, LabelName, MessageId, Revision, Role,
    UnixMs, Voice, WorksetId, WorksetKind, Wpos,
};
use rho_db::RhoDb;

use super::*;
use crate::inference::config::{InferenceModel, InferenceProfile, ReasoningEffort};
use crate::record::Runtime;

fn spec(name: &str) -> AgentSpec {
    AgentSpec {
        runtime: Runtime::Native {
            model: InferenceModel::Sol,
            profile: InferenceProfile {
                effort: ReasoningEffort::High,
                fast_mode: false,
            },
            cache_key: crate::inference::PromptCacheKey::generate(),
        },
        props: [("name".to_owned(), name.to_owned())].into(),
    }
}

async fn db() -> (tempfile::TempDir, RhoDb) {
    let dir = tempfile::tempdir().unwrap();
    let db = RhoDb::open(dir.path().join("db"));
    let mut write = db.write().await;
    write.init_store_tables();
    write.commit();
    (dir, db)
}

fn agent(n: u64) -> AgentId {
    AgentId::from_counter(n, &rho_agent_types::AgentIdDomain(7)).unwrap()
}

fn input(agent: AgentId, message: Option<u64>) -> Record<'static> {
    Record {
        at: UnixMs(5),
        event: Event::carrying(
            agent,
            vec![crate::record::Input {
                role: Role::User,
                message: message.map(|seq| MessageId(ChatSeq(seq))),
                content: vec![ContentPart::Text { text: "hi".into() }],
            }],
        ),
    }
}

fn at_six(event: Event<'static>) -> Record<'static> {
    Record {
        at: UnixMs(6),
        event,
    }
}

#[tokio::test]
async fn agents_fold_only_their_own_rows_and_rewinds_hide_only_theirs() {
    let (_dir, db) = db().await;
    let ws = WorksetId([1; 6]);
    let (a, b) = (agent(1), agent(2));
    let mut write = db.write().await;
    write.create_workset(ws, UnixMs(1), WorksetKind::Isolated, "setup()".into());
    for (id, name) in [(a, "a"), (b, "b")] {
        write
            .append(
                ws,
                &Record {
                    at: UnixMs(2),
                    event: Event::AgentCreated {
                        agent: id,
                        spec: spec(name),
                    },
                },
            )
            .unwrap();
    }
    let a_input = write.append(ws, &input(a, Some(3))).unwrap();
    let b_input = write.append(ws, &input(b, Some(4))).unwrap();
    let a_later = write.append(ws, &input(a, None)).unwrap();
    // A rewind of `a` back to its first input hides it and the later one,
    // but not `b`'s input that sits between them.
    let rewound = write
        .append(
            ws,
            &Record {
                at: UnixMs(9),
                event: Event::Rewound {
                    agent: a,
                    to: a_input,
                },
            },
        )
        .unwrap();
    write.commit();

    let read = db.read();
    assert_eq!(read.workset(ws).unwrap().agents, vec![a, b]);
    assert_eq!(read.workset(ws).unwrap().next, rewound.next());
    let a_rows: Vec<Wpos> = read
        .agent_rows(a, Wpos::ZERO)
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    assert_eq!(a_rows, vec![Wpos(1), rewound]);
    assert!(!a_rows.contains(&a_later));
    let b_rows: Vec<Wpos> = read
        .agent_rows(b, Wpos::ZERO)
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    assert_eq!(b_rows, vec![Wpos(2), b_input]);
    // Delivery is the newest message an input handed over, rewound or
    // not: a message once handed over is not handed over again.
    assert_eq!(read.agent(a).unwrap().delivered, ChatSeq(3));
    assert_eq!(read.agent(b).unwrap().delivered, ChatSeq(4));
}

/// The Claude worker reads `archived` back after a rewind, so the rewind has to
/// take the notice with it.
#[tokio::test]
async fn a_rewind_past_an_archive_takes_it_back() {
    let (_dir, db) = db().await;
    let ws = WorksetId([1; 6]);
    let a = agent(1);
    let mut write = db.write().await;
    write.create_workset(ws, UnixMs(1), WorksetKind::Isolated, "setup()".into());
    write
        .append(
            ws,
            &at_six(Event::AgentCreated {
                agent: a,
                spec: spec("a"),
            }),
        )
        .unwrap();
    let archive = |write: &mut rho_db::WriteTxn| {
        write
            .append(
                ws,
                &at_six(Event::Notice {
                    agent: a,
                    notice: Notice::Archived,
                }),
            )
            .unwrap()
    };
    let before = write.append(ws, &input(a, None)).unwrap();
    let archived = archive(&mut write);
    let after = write.append(ws, &input(a, None)).unwrap();
    assert!(write.agent_head(a).unwrap().native.archived);

    // To a row after the notice: it stands.
    write
        .append(
            ws,
            &at_six(Event::Rewound {
                agent: a,
                to: after,
            }),
        )
        .unwrap();
    assert!(write.agent_head(a).unwrap().native.archived);
    // To the notice itself: it goes, and a rewind to the row before keeps it
    // gone.
    write
        .append(
            ws,
            &at_six(Event::Rewound {
                agent: a,
                to: archived,
            }),
        )
        .unwrap();
    assert!(!write.agent_head(a).unwrap().native.archived);
    write
        .append(
            ws,
            &at_six(Event::Rewound {
                agent: a,
                to: before,
            }),
        )
        .unwrap();
    assert!(!write.agent_head(a).unwrap().native.archived);
    write.commit();
    assert!(!db.read().agent(a).unwrap().native.archived);
}

fn ended(head: &AgentHead) -> Option<TurnEnd> {
    head.last_turn?.ended
}

/// What the user ended of an agent's work stands in its head, on disk,
/// with when, until the agent works again: a cancel until its next
/// request, a stop, which archives it, until its fresh notebook or next
/// request.
#[tokio::test]
async fn what_the_user_ended_stands_until_the_agent_works_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let ws = WorksetId([1; 6]);
    let a = agent(1);
    let notice = |notice| at_six(Event::Notice { agent: a, notice });
    {
        let db = RhoDb::open(&path);
        let mut write = db.write().await;
        write.init_store_tables();
        write.create_workset(ws, UnixMs(1), WorksetKind::Isolated, "setup()".into());
        write
            .append(
                ws,
                &at_six(Event::AgentCreated {
                    agent: a,
                    spec: spec("a"),
                }),
            )
            .unwrap();
        assert_eq!(ended(&write.agent_head(a).unwrap()), None);
        write.append(ws, &notice(Notice::Cancelled)).unwrap();
        let head = write.agent_head(a).unwrap();
        assert_eq!(
            head.last_turn,
            Some(LastTurn {
                at: UnixMs(6),
                ended: Some(TurnEnd::Cancelled)
            })
        );
        assert!(!head.native.archived, "a cancel archives nothing");
        write.append(ws, &input(a, Some(3))).unwrap();
        assert_eq!(ended(&write.agent_head(a).unwrap()), None);
        write.append(ws, &notice(Notice::StoppedByUser)).unwrap();
        write.commit();
    }
    // As a restarted host reads it.
    let db = RhoDb::open(&path);
    let head = db.read().agent(a).unwrap();
    assert_eq!(ended(&head), Some(TurnEnd::Stopped));
    assert!(head.native.archived);
    let mut write = db.write().await;
    write.append(ws, &notice(Notice::FreshNotebook)).unwrap();
    let head = write.agent_head(a).unwrap();
    assert_eq!(ended(&head), None);
    assert!(!head.native.archived);
}

/// A thread's readers are its members whose agent is still on the host:
/// none once they left, or their workset is gone.
#[tokio::test]
async fn a_threads_readers_are_its_members_still_on_the_host() {
    let (_dir, db) = db().await;
    let (ws, other) = (WorksetId([1; 6]), WorksetId([2; 6]));
    let (a, b) = (agent(1), agent(2));
    let mut write = db.write().await;
    write.init_mail_tables();
    for (ws, agent) in [(ws, a), (other, b)] {
        write.create_workset(ws, UnixMs(1), WorksetKind::Isolated, "setup()".into());
        write
            .append(
                ws,
                &at_six(Event::AgentCreated {
                    agent,
                    spec: spec("x"),
                }),
            )
            .unwrap();
    }
    let said = |text: &str| NewMessage {
        from: Address::User,
        voice: Voice::Message,
        content: vec![ContentPart::Text { text: text.into() }],
    };
    let thread = write.post(UnixMs(2), None, said("fix it"), None).unwrap();
    let reply = write
        .post(UnixMs(3), Some(thread), said("and this"), None)
        .unwrap();
    assert_eq!(write.readers_under(reply), Vec::<AgentId>::new());
    write.join(UnixMs(4), thread, a).unwrap();
    write.join(UnixMs(4), thread, b).unwrap();
    // A tangent's readers are its thread's.
    assert_eq!(write.readers_under(reply), [a, b]);
    write.leave(UnixMs(5), thread, a).unwrap();
    assert_eq!(write.readers_under(thread), [b]);
    assert!(write.delete_workset(other));
    assert_eq!(write.readers_under(thread), Vec::<AgentId>::new());
}

#[tokio::test]
async fn a_row_for_an_agent_of_another_workset_is_refused() {
    let (_dir, db) = db().await;
    let (one, two) = (WorksetId([1; 6]), WorksetId([2; 6]));
    let a = agent(1);
    let mut write = db.write().await;
    write.create_workset(one, UnixMs(1), WorksetKind::Isolated, String::new());
    write.create_workset(two, UnixMs(1), WorksetKind::Isolated, String::new());
    write
        .append(
            one,
            &Record {
                at: UnixMs(2),
                event: Event::AgentCreated {
                    agent: a,
                    spec: spec("a"),
                },
            },
        )
        .unwrap();
    assert!(write.append(two, &input(a, None)).is_err());
    assert!(write.append(one, &input(agent(9), None)).is_err());
    assert_eq!(write.append(one, &input(a, None)).unwrap(), Wpos(2));
}

#[tokio::test]
async fn compaction_starts_the_context_after_the_request_it_answered() {
    let (_dir, db) = db().await;
    let ws = WorksetId([3; 6]);
    let a = agent(1);
    let mut write = db.write().await;
    write.create_workset(ws, UnixMs(1), WorksetKind::Isolated, String::new());
    write
        .append(
            ws,
            &Record {
                at: UnixMs(2),
                event: Event::AgentCreated {
                    agent: a,
                    spec: spec("a"),
                },
            },
        )
        .unwrap();
    let request = write
        .append(
            ws,
            &Record {
                at: UnixMs(6),
                event: Event::Request {
                    agent: a,
                    output: Vec::new(),
                    inputs: Vec::new(),
                    notices: Vec::new(),
                    compact: true,
                    turn: None,
                    timing: None,
                },
            },
        )
        .unwrap();
    // A row lands while the compacting response streams: it stays in the
    // context after the compaction.
    let late = write
        .append(
            ws,
            &at_six(Event::Notice {
                agent: a,
                notice: Notice::Error("retry".into()),
            }),
        )
        .unwrap();
    write
        .append(
            ws,
            &at_six(Event::Step {
                agent: a,
                exec: None,
                prose: String::new(),
                carry: crate::inference::Carry::new(serde_json::json!({}), vec![], true),
                usage: None,
            }),
        )
        .unwrap();
    write.commit();
    let head = db.read().agent(a).unwrap();
    assert_eq!(head.native.from, request.next());
    assert_eq!(head.native.from, late);
    assert!(head.native.woken);
}

fn said(from: Address, text: &str) -> NewMessage {
    NewMessage {
        from,
        voice: Voice::Message,
        content: vec![ContentPart::Text { text: text.into() }],
    }
}

fn received(read: &rho_db::ReadTxn, agent: AgentId, after: u64) -> Vec<u64> {
    read.inbox(agent, ChatSeq(after))
        .iter()
        .map(|message| message.id.0.0)
        .collect()
}

fn ids(messages: &[rho_agent_types::Message]) -> Vec<MessageId> {
    messages.iter().map(|message| message.id).collect()
}

/// One agent's words to another stay off the chat: the log, its threads
/// and the client's stream never hold them, and only the addressee reads
/// them, in one order with the user's words, since both take ids from the
/// one sequence.
#[tokio::test]
async fn words_to_an_agent_stay_off_the_chat_and_reach_only_the_addressee() {
    let (_dir, db) = db().await;
    let (a, b, follower) = (agent(1), agent(2), agent(3));
    let words = |text: &str| vec![ContentPart::Text { text: text.into() }];
    let mut write = db.write().await;
    let thread = write
        .post(UnixMs(1), None, said(Address::User, "A's thread"), None)
        .unwrap();
    write.join(UnixMs(2), thread, follower).unwrap();
    write.join(UnixMs(2), thread, b).unwrap();
    let brief = write
        .post_peer(UnixMs(3), a, b, Some(thread), words("brief"))
        .unwrap();
    let user = write
        .post(
            UnixMs(4),
            Some(thread),
            said(Address::User, "and this"),
            None,
        )
        .unwrap();
    let answer = write
        .post_peer(UnixMs(5), b, a, None, words("done"))
        .unwrap();
    let again = write
        .post_peer(UnixMs(6), a, b, Some(thread), words("one more"))
        .unwrap();
    assert!(write.post_peer(UnixMs(7), a, a, None, words("me")).is_err());
    write.commit();

    assert!(
        brief < user && user < answer && answer < again,
        "one sequence"
    );
    let read = db.read();
    for peer in [brief, answer, again] {
        assert_eq!(read.message(peer), None, "no chat message");
    }
    assert_eq!(
        read.mail_since(ChatSeq::ZERO, 100)
            .iter()
            .map(|record| record.seq)
            .collect::<Vec<_>>(),
        [
            thread.0,
            ChatSeq(thread.0.0 + 1),
            ChatSeq(thread.0.0 + 2),
            user.0
        ],
        "the stream holds the thread, its two joins and the user's reply",
    );
    assert_eq!(ids(&read.thread_messages(None, 10)), [thread]);
    assert_eq!(ids(&read.thread_messages(Some(thread), 10)), [user]);

    assert_eq!(received(&read, b, 0), [brief.0.0, user.0.0, again.0.0]);
    assert_eq!(received(&read, b, brief.0.0), [user.0.0, again.0.0]);
    assert_eq!(received(&read, b, user.0.0), [again.0.0]);
    assert_eq!(received(&read, a, 0), [answer.0.0]);
    assert_eq!(received(&read, follower, 0), [user.0.0]);
    let [first, ..] = &read.inbox(b, ChatSeq::ZERO)[..] else {
        panic!("b has mail");
    };
    assert_eq!(
        (first.from, first.voice, first.parent, first.revision),
        (
            Address::Agent(a),
            Voice::ToAgent(b),
            Some(thread),
            Revision::Original
        )
    );
    assert_eq!(read.inbox(a, ChatSeq::ZERO)[0].parent, None);
    assert_eq!(read.peer_message(again), read.inbox(b, user.0).pop());
}

/// Peer mail is in the host's database: a restarted host hands an agent
/// what it had not read, after the newest message a request carried it,
/// and its sequence goes on past it, so a later chat message takes no id
/// a peer message has.
#[tokio::test]
async fn peer_mail_survives_a_restart_and_keeps_its_place_in_the_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let ws = WorksetId([1; 6]);
    let (a, b) = (agent(1), agent(2));
    let words = |text: &str| vec![ContentPart::Text { text: text.into() }];
    let (read_one, unread) = {
        let db = RhoDb::open(&path);
        let mut write = db.write().await;
        write.init_store_tables();
        write.create_workset(ws, UnixMs(1), WorksetKind::Isolated, "setup()".into());
        write
            .append(
                ws,
                &at_six(Event::AgentCreated {
                    agent: b,
                    spec: spec("b"),
                }),
            )
            .unwrap();
        let read_one = write
            .post_peer(UnixMs(2), a, b, None, words("read before the restart"))
            .unwrap();
        let unread = write
            .post_peer(UnixMs(3), a, b, None, words("sent before the restart"))
            .unwrap();
        // A request carried the first; the process died before the second.
        write.append(ws, &input(b, Some(read_one.0.0))).unwrap();
        write.commit();
        (read_one, unread)
    };
    // As a restarted host reads it.
    let db = RhoDb::open(&path);
    let mut write = db.write().await;
    write.init_store_tables();
    let later = write
        .post(UnixMs(4), None, said(Address::User, "later"), None)
        .unwrap();
    write.commit();
    assert_eq!(later.0.0, unread.0.0 + 1, "the log skips the peers' ids");
    let read = db.read();
    let delivered = read.agent(b).unwrap().delivered;
    assert_eq!(delivered, read_one.0);
    assert_eq!(
        ids(&read.inbox(b, delivered)),
        [unread],
        "only what no request carried"
    );
    assert_eq!(
        read.peer_message(unread).unwrap().content,
        words("sent before the restart")
    );
}

/// Labels fold from the log: a name that is no label becomes a plain tag
/// when a thread takes it, a rename moves it on every thread that carries
/// it, and a removal takes it off every one. Only a root carries labels.
#[tokio::test]
async fn labels_move_and_go_with_every_thread_that_carries_them() {
    let (_dir, db) = db().await;
    let name = |text| LabelName::parse(text).unwrap();
    let (tide, flaky, reef) = (name("tide"), name("flaky"), name("reef"));
    let mut write = db.write().await;
    let at = UnixMs(5);
    let one = write
        .post(at, None, said(Address::User, "one"), None)
        .unwrap();
    let two = write
        .post(at, None, said(Address::User, "two"), None)
        .unwrap();
    let reply = write
        .post(at, Some(one), said(Address::User, "reply"), None)
        .unwrap();
    write.set_label(
        at,
        &tide,
        Some(LabelBinding::Repo("git@github.com:org/tide.git".into())),
    );
    write
        .tag(at, one, vec![tide.clone(), flaky.clone(), tide.clone()])
        .unwrap();
    write
        .tag(at, two, vec![flaky.clone(), tide.clone()])
        .unwrap();
    assert!(
        write.tag(at, reply, vec![tide.clone()]).is_err(),
        "a reply is no thread"
    );
    let head = db_head(&mut write);
    write
        .tag(at, one, vec![tide.clone(), flaky.clone()])
        .unwrap();
    assert_eq!(db_head(&mut write), head, "the same labels log nothing");
    assert!(
        write.rename_label(at, &tide, &flaky).is_err(),
        "a name in use"
    );
    assert!(
        write.rename_label(at, &reef, &name("xx")).is_err(),
        "no such label"
    );
    write.rename_label(at, &tide, &reef).unwrap();
    write.set_label(at, &flaky, None);
    write.commit();

    let read = db.read();
    assert_eq!(read.label(&flaky), None);
    assert_eq!(read.label(&tide), None);
    assert_eq!(
        read.label(&reef),
        Some(LabelBinding::Repo("git@github.com:org/tide.git".into()))
    );
    assert_eq!(read.thread_labels(one), [reef.clone()]);
    assert_eq!(read.thread_labels(two), [reef.clone()]);
    assert_eq!(read.labeled(&reef), [one, two]);
    assert!(read.labeled(&flaky).is_empty());
    assert!(read.labeled(&tide).is_empty());
    assert_eq!(read.thread(reply).unwrap().labels, [reef]);
    let logged: Vec<_> = read
        .mail_since(ChatSeq::ZERO, usize::MAX)
        .into_iter()
        .filter_map(|record| match record.event {
            ChatEvent::Label { name, binding } => Some(format!("{name}={binding:?}")),
            _ => None,
        })
        .collect();
    assert_eq!(
        logged,
        [
            "tide=Some(Repo(\"git@github.com:org/tide.git\"))",
            "flaky=Some(Tag)",
            "flaky=None"
        ]
    );
}

/// A one-letter label made when a letter was a name stays the thread's
/// and is read back from the index, but no new one is made, by a tag or
/// a rename, even when the wire brings one.
#[tokio::test]
async fn a_one_letter_label_made_before_stays_but_none_is_made() {
    let (_dir, db) = db().await;
    let old = LabelName::kept("p").unwrap();
    let new = LabelName::kept("q").unwrap();
    let tide = LabelName::parse("tide").unwrap();
    let mut write = db.write().await;
    let at = UnixMs(5);
    let one = write
        .post(at, None, said(Address::User, "one"), None)
        .unwrap();
    write.set_label(at, &old, Some(LabelBinding::Tag));
    write.tag(at, one, vec![old.clone()]).unwrap();
    write.commit();

    let mut write = db.write().await;
    assert!(write.tag(at, one, vec![old.clone(), new.clone()]).is_err());
    assert!(write.rename_label(at, &old, &new).is_err());
    write.tag(at, one, vec![old.clone(), tide.clone()]).unwrap();
    write.commit();

    let read = db.read();
    assert_eq!(read.label(&old), Some(LabelBinding::Tag));
    assert_eq!(read.label(&new), None);
    assert_eq!(read.thread_labels(one), [old.clone(), tide]);
    assert_eq!(read.labeled(&old), [one]);
}

/// A message reaches the members of the thread it is posted in and of the
/// threads above it, by the nearest record for each agent, never its
/// sender. A resend under a client id is one message.
#[tokio::test]
async fn chat_delivers_down_the_tree_but_never_to_the_sender() {
    let (_dir, db) = db().await;
    let ws = WorksetId([4; 6]);
    let (a, b, c) = (agent(1), agent(2), agent(3));
    let mut write = db.write().await;
    write.create_workset(
        ws,
        UnixMs(1),
        WorksetKind::Host { cwd: "/tmp".into() },
        String::new(),
    );
    for (agent, name) in [(a, "a"), (b, "b"), (c, "c")] {
        write
            .append(
                ws,
                &Record {
                    at: UnixMs(2),
                    event: Event::AgentCreated {
                        agent,
                        spec: spec(name),
                    },
                },
            )
            .unwrap();
    }
    // A new store's chat is empty: the first root is its first event. A
    // root reaches nobody.
    let rho = write
        .post(UnixMs(3), None, said(Address::User, "rho"), None)
        .unwrap();
    assert_eq!(rho, MessageId(ChatSeq(1)));
    // The user starts work under the root; a resend under its client id
    // is the same message and logs nothing.
    let work = write
        .post(
            UnixMs(4),
            Some(rho),
            said(Address::User, "Fix it"),
            Some(78),
        )
        .unwrap();
    assert_eq!(work, MessageId(ChatSeq(2)));
    let again = write
        .post(
            UnixMs(4),
            Some(rho),
            said(Address::User, "resent"),
            Some(78),
        )
        .unwrap();
    assert_eq!(again, work);
    assert_eq!(db_head(&mut write), 2);
    // `a` joins the root: it hears everything under it. `b` joins the work.
    write.join(UnixMs(5), rho, a).unwrap();
    write.join(UnixMs(5), work, b).unwrap();
    // Joining again logs nothing.
    write.join(UnixMs(5), work, b).unwrap();
    assert_eq!(db_head(&mut write), 4);
    let both = write
        .post(UnixMs(6), Some(work), said(Address::User, "both"), None)
        .unwrap();
    // `b` writes to `a`, who hears it; `b` is the sender.
    let reply = write
        .post(
            UnixMs(7),
            Some(work),
            NewMessage {
                voice: Voice::ToAgent(a),
                ..said(Address::Agent(b), "me too")
            },
            None,
        )
        .unwrap();
    // An agent's words to the user reach no agent.
    let to_user = write
        .post(
            UnixMs(7),
            Some(work),
            said(Address::Agent(b), "for the user"),
            None,
        )
        .unwrap();
    // A subthread under `b`'s reply reaches both through their joins above.
    let deeper = write
        .post(UnixMs(8), Some(reply), said(Address::User, "deeper"), None)
        .unwrap();
    // `b` leaves the subthread: it hears nothing more there, `a` still does.
    write.leave(UnixMs(9), reply, b).unwrap();
    let after_leave = write
        .post(UnixMs(10), Some(reply), said(Address::User, "b gone"), None)
        .unwrap();
    // Leaving where nothing made you a member logs nothing; where a join
    // above did, it does.
    let head = db_head(&mut write);
    write.leave(UnixMs(12), work, c).unwrap();
    assert_eq!(db_head(&mut write), head);
    write.leave(UnixMs(12), work, a).unwrap();
    assert_eq!(db_head(&mut write), head + 1);
    let elsewhere = write
        .post(
            UnixMs(13),
            Some(rho),
            said(Address::User, "still the root"),
            None,
        )
        .unwrap();
    // Refused, and logs nothing: an empty message, a parent that is not.
    for (parent, text) in [(Some(work), "  "), (Some(MessageId(ChatSeq(999))), "x")] {
        assert!(
            write
                .post(UnixMs(14), parent, said(Address::User, text), None)
                .is_err()
        );
    }
    let seqs = db_head(&mut write);
    write.commit();

    let read = db.read();
    assert_eq!(read.mail_head(), ChatSeq(seqs));
    assert_eq!(
        received(&read, a, 0),
        [both, reply, deeper, after_leave, elsewhere].map(|id| id.0.0)
    );
    assert_eq!(received(&read, b, 0), [both, deeper].map(|id| id.0.0));
    assert!(received(&read, c, 0).is_empty());
    assert_eq!(
        received(&read, a, both.0.0),
        [reply, deeper, after_leave, elsewhere].map(|id| id.0.0)
    );
    assert!(
        read.recipients_of(&read.message(to_user).unwrap())
            .is_empty()
    );
    // The tree as it stands.
    assert_eq!(ids(&read.thread_messages(None, 10)), [rho]);
    assert_eq!(ids(&read.thread_messages(Some(rho), 10)), [work, elsewhere]);
    assert_eq!(ids(&read.thread_messages(Some(work), 1)), [to_user]);
    assert_eq!(
        ids(&read.thread_messages(Some(reply), 10)),
        [deeper, after_leave]
    );
    assert_eq!(read.message(deeper).unwrap().parent, Some(reply));
    // Members as a new message under each would see them: the root's `a`
    // left the work, `b` left the reply.
    assert_eq!(read.members_under(Some(rho)), [a]);
    assert_eq!(read.members_under(Some(work)), [b]);
    assert_eq!(read.members_under(Some(reply)), Vec::<AgentId>::new());
    assert_eq!(read.members_under(None), Vec::<AgentId>::new());
    let thread = read.thread(reply).unwrap();
    assert_eq!(thread.name, "me too");
    assert_eq!(
        thread.path,
        vec![
            (rho, "rho".to_owned()),
            (work, "Fix it".to_owned()),
            (reply, "me too".to_owned())
        ]
    );
    assert!(read.thread(MessageId(ChatSeq(999))).is_none());
    assert!(
        read.message(MessageId(ChatSeq(3))).is_none(),
        "a join is not a message"
    );
}

/// A move is a parent change: the subtree follows, nothing is delivered
/// again, and a move to where a message is logs nothing, as does a name a
/// thread has.
#[tokio::test]
async fn chat_moves_subtrees_and_names_threads() {
    let (_dir, db) = db().await;
    let (a, b) = (agent(1), agent(2));
    let mut write = db.write().await;
    let rho = write
        .post(UnixMs(1), None, said(Address::User, "rho"), None)
        .unwrap();
    let ops = write
        .post(UnixMs(1), None, said(Address::User, "ops"), None)
        .unwrap();
    let work = write
        .post(UnixMs(2), Some(rho), said(Address::User, "Fix it"), None)
        .unwrap();
    write.join(UnixMs(3), work, a).unwrap();
    let kept = write
        .post(UnixMs(4), Some(work), said(Address::User, "one"), None)
        .unwrap();
    let aside = write
        .post(
            UnixMs(5),
            Some(kept),
            NewMessage {
                voice: Voice::ToAgent(a),
                ..said(Address::Agent(b), "an aside")
            },
            None,
        )
        .unwrap();
    // Refused, and logs nothing: under itself, under its own child, a
    // message that is not.
    let before = db_head(&mut write);
    assert!(write.reparent(UnixMs(6), work, Some(work)).is_err());
    assert!(write.reparent(UnixMs(6), work, Some(aside)).is_err());
    assert!(
        write
            .reparent(UnixMs(6), MessageId(ChatSeq(999)), Some(ops))
            .is_err()
    );
    assert!(
        write
            .reparent(UnixMs(6), kept, Some(MessageId(ChatSeq(999))))
            .is_err()
    );
    assert_eq!(db_head(&mut write), before);
    // Where it is: nothing.
    write.reparent(UnixMs(6), work, Some(rho)).unwrap();
    assert_eq!(db_head(&mut write), before);
    // The work moves to ops; `kept` and `aside` go with it.
    write.reparent(UnixMs(7), work, Some(ops)).unwrap();
    // `kept` becomes a root of its own, taking `aside`.
    write.reparent(UnixMs(8), kept, None).unwrap();
    // Names: given, the same again, taken back.
    write.name(UnixMs(9), work, "  Fixed   it ".into()).unwrap();
    let named = db_head(&mut write);
    write.name(UnixMs(9), work, "Fixed it".into()).unwrap();
    assert_eq!(
        db_head(&mut write),
        named,
        "a name a thread has logs nothing"
    );
    write.name(UnixMs(10), aside, "An aside".into()).unwrap();
    write.name(UnixMs(11), aside, String::new()).unwrap();
    // The host's own naming yields to a name a thread has, and to nothing.
    assert!(
        !write
            .name_unnamed(UnixMs(12), work, "Other".into())
            .unwrap()
    );
    assert!(!write.name_unnamed(UnixMs(12), aside, "  ".into()).unwrap());
    assert!(
        write
            .name_unnamed(UnixMs(12), aside, "Set aside".into())
            .unwrap()
    );
    assert!(
        !write
            .name_unnamed(UnixMs(12), aside, "Again".into())
            .unwrap()
    );
    assert!(
        write
            .name(UnixMs(11), MessageId(ChatSeq(999)), "x".into())
            .is_err()
    );
    write.commit();

    let read = db.read();
    assert_eq!(ids(&read.thread_messages(None, 10)), [rho, ops, kept]);
    assert_eq!(
        ids(&read.thread_messages(Some(rho), 10)),
        Vec::<MessageId>::new()
    );
    assert_eq!(ids(&read.thread_messages(Some(ops), 10)), [work]);
    assert_eq!(
        ids(&read.thread_messages(Some(work), 10)),
        Vec::<MessageId>::new()
    );
    assert_eq!(ids(&read.thread_messages(Some(kept), 10)), [aside]);
    assert_eq!(read.message(work).unwrap().parent, Some(ops));
    assert_eq!(read.message(kept).unwrap().parent, None);
    assert_eq!(read.message(aside).unwrap().parent, Some(kept));
    let thread = read.thread(work).unwrap();
    assert_eq!(thread.name, "Fixed it");
    assert_eq!(
        thread.path,
        vec![(ops, "ops".to_owned()), (work, "Fixed it".to_owned())]
    );
    assert_eq!(thread.members, [a]);
    assert_eq!(read.thread(aside).unwrap().name, "Set aside");
    assert_eq!(
        read.thread(aside).unwrap().path,
        vec![(kept, "one".to_owned()), (aside, "Set aside".to_owned())]
    );
    // `a` heard what came while it was a member; the moves delivered
    // nothing.
    assert_eq!(received(&read, a, 0), vec![kept.0.0, aside.0.0]);
    let events: Vec<_> = read.mail_since(ChatSeq::ZERO, 100);
    let moves = events
        .iter()
        .filter(|record| matches!(record.event, ChatEvent::Reparented { .. }))
        .count();
    let names = events
        .iter()
        .filter(|record| matches!(record.event, ChatEvent::Named { .. }))
        .count();
    assert_eq!((moves, names), (2, 4));
}

fn db_head(write: &mut rho_db::WriteTxn) -> u64 {
    write
        .open_table(redb::TableDefinition::<
            u64,
            rho_db::Sen<rho_agent_types::ChatRecord>,
        >::new("chat_log"))
        .iter()
        .next_back()
        .map_or(0, |(key, _)| key.value())
}

/// A workset's props are what Python said last before its first agent;
/// after that they are fixed.
#[tokio::test]
async fn workset_props_are_set_before_the_first_agent_only() {
    let (_dir, db) = db().await;
    let workset = WorksetId([3; 6]);
    let mut write = db.write().await;
    write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
    set_props(&mut write, workset, policy("first")).unwrap();
    set_props(&mut write, workset, policy("second")).unwrap();
    create_agent(&mut write, workset, 1);
    let error = set_props(&mut write, workset, policy("third")).unwrap_err();
    assert!(error.to_string().contains("once after it"), "{error}");
    write.commit();
    assert_eq!(db.read().workset(workset).unwrap().props, policy("second"));
}

/// A workset made before its policy named it gets its props once, also
/// with agents, and keeps them from then on.
#[tokio::test]
async fn a_workset_without_props_sets_them_once_after_its_first_agent() {
    let (_dir, db) = db().await;
    let workset = WorksetId([4; 6]);
    let mut write = db.write().await;
    write.create_workset(workset, UnixMs(1), WorksetKind::Isolated, String::new());
    create_agent(&mut write, workset, 2);
    set_props(&mut write, workset, policy("late")).unwrap();
    let error = set_props(&mut write, workset, policy("again")).unwrap_err();
    assert!(error.to_string().contains("once after it"), "{error}");
    write.commit();
    assert_eq!(db.read().workset(workset).unwrap().props, policy("late"));
}

fn policy(name: &str) -> rho_agent_types::Props {
    [("policy".to_owned(), name.to_owned())].into()
}

fn set_props(
    write: &mut rho_db::WriteTxn,
    workset: WorksetId,
    props: rho_agent_types::Props,
) -> anyhow::Result<Wpos> {
    write.append(
        workset,
        &Record {
            at: UnixMs(2),
            event: Event::WorksetPropsSet { props },
        },
    )
}

fn create_agent(write: &mut rho_db::WriteTxn, workset: WorksetId, n: u64) {
    write
        .append(
            workset,
            &Record {
                at: UnixMs(3),
                event: Event::AgentCreated {
                    agent: agent(n),
                    spec: spec("a"),
                },
            },
        )
        .unwrap();
}

#[tokio::test]
async fn an_answered_ask_keeps_its_body_even_if_its_answer_moves() {
    use rho_agent_types::Revision;

    let (_dir, db) = db().await;
    let mut write = db.write().await;
    let (a, b) = (agent(1), agent(2));
    let at = UnixMs(20);
    let channel = write
        .post(at, None, said(Address::User, "rho"), None)
        .unwrap();
    let thread = write
        .post(at, Some(channel), said(Address::User, "Fix it"), None)
        .unwrap();
    let other = write
        .post(at, Some(channel), said(Address::User, "Other idea"), None)
        .unwrap();
    let asked = said(Address::Agent(a), "Which clock?");
    let ask = write.post(at, Some(thread), asked.clone(), None).unwrap();
    let spare_ask = write.post(at, Some(thread), asked, None).unwrap();
    let revised = said(Address::Agent(a), "Which monotonic clock?").content;
    write
        .post(
            at,
            Some(other),
            said(Address::User, "Use the old host"),
            None,
        )
        .unwrap();
    assert!(
        write
            .edit(at, b, ask, revised.clone())
            .unwrap_err()
            .to_string()
            .contains("own words")
    );
    write.edit(at, a, ask, revised.clone()).unwrap();
    write
        .post(at, Some(thread), said(Address::User, "I'm back"), None)
        .unwrap();
    let settles = rho_agent_types::MessageVersion {
        message: ask,
        version: write.mail_version(ask).unwrap(),
    };
    let answer = write
        .post_user_reply(
            at,
            Some(thread),
            rho_agent_types::ThreadReply {
                settles: Some(settles),
            },
            said(Address::User, "Use mock time").content,
            91,
        )
        .unwrap();
    write.reparent(at, answer, Some(other)).unwrap();
    write.reparent(at, ask, Some(other)).unwrap();
    let err = write
        .edit(at, a, ask, said(Address::Agent(a), "Ship it").content)
        .unwrap_err();
    assert!(err.to_string().contains("already answered"));
    // Another ask by the same writer in the same thread is still editable.
    write.edit(at, a, spare_ask, revised.clone()).unwrap();
    assert!(
        write
            .delete(at, a, ask)
            .unwrap_err()
            .to_string()
            .contains("already answered")
    );

    let note = write
        .post(
            at,
            Some(thread),
            said(Address::Agent(a), "Transient report"),
            None,
        )
        .unwrap();
    let reply = write
        .post(
            at,
            Some(note),
            said(Address::Agent(b), "Context to retain"),
            None,
        )
        .unwrap();
    write.delete(at, a, note).unwrap();
    assert!(
        write
            .edit(at, a, note, revised)
            .unwrap_err()
            .to_string()
            .contains("deleted")
    );
    write.commit();

    let read = db.read();
    let ask = read.message(ask).unwrap();
    let answer = read.message(answer).unwrap();
    assert_eq!(
        answer.thread_reply.and_then(|reply| reply.settles),
        Some(settles)
    );
    assert_eq!(answer.parent, Some(other));
    assert_eq!(ask.text(), "Which monotonic clock?");
    assert!(matches!(ask.revision, Revision::Edited { .. }));
    assert!(ask.pings_user());
    let removed = read.message(note).unwrap();
    assert_eq!(removed.revision, Revision::Deleted);
    assert!(removed.text().is_empty());
    assert_eq!(read.message(reply).unwrap().parent, Some(note));
}

#[tokio::test]
async fn live_project_mail_tracks_each_writer_until_the_next_user_post() {
    let (_dir, db) = db().await;
    let mut write = db.write().await;
    let (a, b) = (agent(1), agent(2));
    let at = UnixMs(20);
    // A thread an agent started: its opening words are its live message.
    let thread = write
        .post(at, None, said(Address::Agent(a), "Release checks"), None)
        .unwrap();
    assert_eq!(write.live_project_mail(thread, a), Some(thread), "a root");
    assert_eq!(write.live_project_mail(thread, b), None);

    let words = |agent, text| said(Address::Agent(agent), text);
    let quiet = write
        .post(at, Some(thread), words(b, "Checking offsets"), None)
        .unwrap();
    assert_eq!(write.live_project_mail(thread, a), Some(thread));
    assert_eq!(write.live_project_mail(thread, b), Some(quiet));
    assert_eq!(
        write.live_project_mail(quiet, b),
        None,
        "a tangent owns its own slot"
    );

    let user = write
        .post(
            at,
            Some(thread),
            said(Address::User, "Start with Monday"),
            None,
        )
        .unwrap();
    assert_eq!(write.live_project_mail(thread, a), None);
    assert_eq!(write.live_project_mail(thread, b), None);
    let current = write
        .post(at, Some(thread), words(b, "Which timezone?"), None)
        .unwrap();
    assert_eq!(write.live_project_mail(thread, b), Some(current));
    write.delete(at, b, current).unwrap();
    assert_eq!(
        write.live_project_mail(thread, b),
        None,
        "past the last user post"
    );
    write.reparent(at, user, Some(quiet)).unwrap();
    assert_eq!(write.live_project_mail(thread, b), Some(quiet));
}

#[tokio::test]
async fn a_flash_needs_both_its_original_deadline_and_a_newer_item_in_the_same_thread() {
    use rho_agent_types::FLASH_LIFETIME;
    let (_dir, db) = db().await;
    let (a, b) = (agent(1), agent(2));
    let mut write = db.write().await;
    let posted = UnixMs(3_000);
    let deadline = posted + FLASH_LIFETIME;
    let root = write
        .post(UnixMs(1), None, said(Address::User, "Atlas"), None)
        .unwrap();
    let thread = write
        .post(
            UnixMs(2),
            Some(root),
            said(Address::User, "Fix the clock"),
            None,
        )
        .unwrap();
    let elsewhere = write
        .post(
            UnixMs(3),
            Some(root),
            said(Address::User, "Fix the printer"),
            None,
        )
        .unwrap();
    write.join(UnixMs(4), thread, b).unwrap();

    // A thread's root takes a flash; words between agents, in no thread,
    // take none.
    let peer = write
        .post_peer(
            UnixMs(4),
            a,
            b,
            Some(root),
            said(Address::Agent(a), "brief").content,
        )
        .unwrap();
    assert!(
        write
            .post_flash(posted, peer, a, said(Address::Agent(a), "progress").content)
            .is_err()
    );
    let on_root = write
        .post_flash(posted, root, a, said(Address::Agent(a), "progress").content)
        .unwrap();
    write.delete(posted, a, on_root).unwrap();
    let first = write
        .post_flash(
            posted,
            thread,
            a,
            said(Address::Agent(a), "trying monotonic").content,
        )
        .unwrap();
    assert_eq!(write.live_project_mail(thread, a), None);
    let second = write
        .post_flash(
            UnixMs(posted.0 + 180_000),
            thread,
            b,
            said(Address::Agent(b), "testing now").content,
        )
        .unwrap();
    let edited_at = UnixMs(deadline.0 - 1);
    let edited = said(Address::Agent(a), "trying the overflow case").content;
    write.edit(edited_at, a, first, edited).unwrap();
    assert!(!write.expire_flash(edited_at, first));
    write.commit();
    let read = db.read();
    let decoded = read.message(first).unwrap();
    assert_eq!(decoded.voice, Voice::Flash);
    assert_eq!(decoded.at, posted);
    assert_eq!(decoded.version().1, edited_at);
    assert_eq!(decoded.flash_deadline(), Some(deadline));
    assert!(!decoded.pings_user());
    assert!(
        read.inbox(b, ChatSeq::ZERO)
            .iter()
            .all(|item| item.id != first),
        "a flash never reaches agents"
    );
    assert!(
        read.flash_deadlines().contains(&(first, deadline)),
        "restart restores the original deadline"
    );
    drop(read);

    let mut write = db.write().await;
    assert!(
        write.expire_flash(deadline, first),
        "a newer flash from another writer qualifies"
    );
    let later = deadline + FLASH_LIFETIME;
    write
        .post(
            later,
            Some(elsewhere),
            said(Address::User, "Not that printer"),
            None,
        )
        .unwrap();
    assert!(
        !write.expire_flash(later, second),
        "an item in another thread doesn't qualify"
    );
    let third = write
        .post(
            UnixMs(later.0 + 1),
            Some(thread),
            said(Address::User, "Try a second clock"),
            None,
        )
        .unwrap();
    assert!(
        !write.expire_flash(later, second),
        "the post emits one tombstone, not two"
    );
    write.commit();

    let read = db.read();
    assert!(read.flash_deadlines().is_empty());
    assert_eq!(read.message(first).unwrap().revision, Revision::Deleted);
    assert_eq!(read.message(second).unwrap().revision, Revision::Deleted);
    assert_eq!(read.message(third).unwrap().text(), "Try a second clock");
    let rows = read.mail_since(ChatSeq(third.0.0 - 1), 4);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].event, ChatEvent::Deleted { message: second });
    assert!(read.search_mail("testing now", None, 8).unwrap().is_empty());
}

#[tokio::test]
async fn a_rewind_takes_back_only_the_current_words_its_turn_wrote() {
    let (_dir, db) = db().await;
    let mut write = db.write().await;
    let at = UnixMs(10);
    let ws = WorksetId([3; 6]);
    let (a, b) = (agent(1), agent(2));
    write.create_workset(ws, at, WorksetKind::Isolated, "setup()".into());
    write
        .append(
            ws,
            &Record {
                at,
                event: Event::AgentCreated {
                    agent: a,
                    spec: spec("a"),
                },
            },
        )
        .unwrap();
    let root = write
        .post(at, None, said(Address::User, "Atlas"), None)
        .unwrap();
    let thread = write
        .post(at, Some(root), said(Address::User, "Clocks"), None)
        .unwrap();
    let send = |writer, text| said(Address::Agent(writer), text);
    let log_mail = |write: &mut rho_db::WriteTxn, message: MessageId| {
        let version = write.mail_version(message);
        write
            .append(
                ws,
                &Record {
                    at,
                    event: Event::MailWritten {
                        agent: a,
                        message,
                        version,
                    },
                },
            )
            .unwrap()
    };
    let older = write
        .post(at, Some(thread), send(a, "What date?"), None)
        .unwrap();
    log_mail(&mut write, older);
    let cross = write
        .post(at, Some(thread), send(b, "Which monotonic clock?"), None)
        .unwrap();
    let to = log_mail(&mut write, cross);
    let later = write
        .post(at, Some(thread), send(a, "Which timezone?"), None)
        .unwrap();
    log_mail(&mut write, later);
    write
        .edit(at, a, later, send(a, "Which local timezone?").content)
        .unwrap();
    log_mail(&mut write, later);
    write
        .append(
            ws,
            &Record {
                at,
                event: Event::Rewound { agent: a, to },
            },
        )
        .unwrap();
    write.commit();

    let read = db.read();
    let taken = read.message(later).unwrap();
    assert_eq!(
        taken.text(),
        "Which local timezone?",
        "retain the version the user read"
    );
    assert!(matches!(taken.revision, Revision::TakenBack { .. }));
    assert!(!taken.pings_user());
    assert_eq!(read.message(older).unwrap().pings_user(), true);
    let cross = read.message(cross).unwrap();
    assert_eq!(cross.from, Address::Agent(b));
    assert!(cross.pings_user());
}

/// An agent joining a thread from a message receives all the user said in
/// it from that message on, a tangent's words among them, in order: what
/// came while a start cloned. Not what came before, not an agent's words,
/// not words taken back, and not another thread's.
#[tokio::test]
async fn joining_from_a_message_hands_what_the_user_said_since() {
    let (_dir, db) = db().await;
    let (a, b) = (agent(1), agent(2));
    let mut write = db.write().await;
    let at = UnixMs(5);
    let other = write
        .post(at, None, said(Address::User, "other"), None)
        .unwrap();
    let root = write
        .post(at, None, said(Address::User, "deploy"), None)
        .unwrap();
    let early = write
        .post(at, Some(root), said(Address::User, "early"), None)
        .unwrap();
    let origin = write
        .post(at, Some(root), said(Address::User, "the retry"), None)
        .unwrap();
    let tangent = write
        .post(at, Some(early), said(Address::User, "aside"), None)
        .unwrap();
    write
        .post(at, Some(root), said(Address::Agent(b), "an agent's"), None)
        .unwrap();
    let gone = write
        .post(at, Some(root), said(Address::User, "gone"), None)
        .unwrap();
    crate::store::mail::mark_deleted(&mut write, at, gone);
    write
        .post(at, Some(other), said(Address::User, "elsewhere"), None)
        .unwrap();
    let after = write
        .post(at, Some(root), said(Address::User, "after"), None)
        .unwrap();
    write.join_from(at, root, origin, a).unwrap();
    write.join_from(at, root, root, b).unwrap();
    let later = write
        .post(at, Some(root), said(Address::User, "later"), None)
        .unwrap();
    write.commit();
    let read = db.read();
    let seqs = |ids: &[MessageId]| ids.iter().map(|id| id.0.0).collect::<Vec<_>>();
    assert_eq!(
        received(&read, a, 0),
        seqs(&[origin, tangent, after, later]),
        "the tangent came after the origin, though under an earlier message"
    );
    assert_eq!(
        received(&read, b, 0),
        seqs(&[root, early, origin, tangent, after, later])
    );
    assert_eq!(read.members_under(Some(root)), vec![a, b]);
}

#[tokio::test]
async fn a_stop_is_logged_once_per_agent_per_stop_and_is_not_in_the_inbox() {
    let (_dir, db) = db().await;
    let mut write = db.write().await;
    let (a, b) = (agent(1), agent(2));
    let at = UnixMs(90);
    let root = write
        .post(at, None, said(Address::User, "tide"), None)
        .unwrap();
    let work = write
        .post(at, Some(root), said(Address::User, "Carry on"), None)
        .unwrap();
    write.join(at, work, a).unwrap();
    write.join(at, work, b).unwrap();
    let sender = Address::System {
        agent: a,
        stop: rho_agent_types::Stop::Lost,
        since: UnixMs(75),
    };
    let stop = write
        .post_stop(at, work, sender, "lost · worker exited".into())
        .unwrap()
        .unwrap();
    write.reparent(at, stop, Some(root)).unwrap();
    write.commit();

    let mut write = db.write().await;
    assert_eq!(
        write
            .post_stop(UnixMs(96), work, sender, "repeat".into())
            .unwrap(),
        None
    );
    let next = Address::System {
        agent: a,
        stop: rho_agent_types::Stop::Lost,
        since: UnixMs(95),
    };
    let again = write
        .post_stop(UnixMs(96), work, next, "lost again".into())
        .unwrap()
        .unwrap();
    write.commit();
    let read = db.read();
    assert_eq!(read.message(stop).unwrap().from, sender);
    assert_eq!(read.message(again).unwrap().pings_user(), true);
    assert!(read.inbox(a, ChatSeq::ZERO).is_empty());
    assert!(read.inbox(b, ChatSeq::ZERO).is_empty());
}

#[tokio::test]
async fn mail_search_sees_the_current_subject_and_body_only_inside_scope() {
    let (_dir, db) = db().await;
    let mut write = db.write().await;
    let at = UnixMs(7);
    let a = agent(7);
    let tide = LabelName::parse("tide").unwrap();
    let topic = write
        .post(at, None, said(Address::User, "Set it up"), None)
        .unwrap();
    write
        .name(at, topic, "NAPI socket strategy".into())
        .unwrap();
    write.tag(at, topic, vec![tide.clone()]).unwrap();
    let reply = write
        .post(
            at,
            Some(topic),
            said(Address::Agent(a), "Use protocol Polling."),
            None,
        )
        .unwrap();
    let removed = write
        .post(
            at,
            Some(topic),
            said(Address::Agent(a), "Never NAPI socket."),
            None,
        )
        .unwrap();
    write
        .edit(
            at,
            a,
            reply,
            said(Address::Agent(a), "Use a native NAPI socket.").content,
        )
        .unwrap();
    write.delete(at, a, removed).unwrap();
    // A tangent is in its root's scope, though it carries no label.
    let aside = write
        .post(
            at,
            Some(reply),
            said(Address::User, "Why a socket, NAPI?"),
            None,
        )
        .unwrap();
    let reef = write
        .post(at, None, said(Address::User, "reef"), None)
        .unwrap();
    let different = write
        .post(
            at,
            Some(reef),
            said(Address::User, "Test NAPI socket."),
            None,
        )
        .unwrap();
    write.commit();

    let read = db.read();
    let scoped = read.search_mail("Socket NAPI", Some(&tide), 10).unwrap();
    assert_eq!(
        scoped
            .iter()
            .map(|hit| (hit.thread, hit.message))
            .collect::<Vec<_>>(),
        [(reply, aside), (topic, reply), (topic, topic)]
    );
    assert_eq!(
        (&*scoped[1].subject, &*scoped[1].excerpt),
        ("NAPI socket strategy", "Use a native NAPI socket.")
    );
    assert_eq!(
        read.search_mail("socket NAPI", None, 1).unwrap()[0].message,
        different
    );
    assert!(read.search_mail("polling", None, 10).unwrap().is_empty());
    let nowhere = LabelName::parse("nowhere").unwrap();
    assert!(read.search_mail("NAPI", Some(&nowhere), 10).is_err());
}
