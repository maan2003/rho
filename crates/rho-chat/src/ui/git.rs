//! The window's side of a push or a fetch that waits for the user's word
//! ([`crate::git`]): the thread it shows in, the card it deals, and the
//! user's `space a` and `space x` on it.

use std::collections::BTreeMap;

use gpui::{App, Context};
use rho_agent_hosts::git::GitEvent;
use rho_agent_hosts::protocol::GitDecision;
use rho_dealer::curve::{AGENT_BLOCKED_HEAD_START, Curve};
use rho_dealer::facts::Seen;
use rho_dealer::rank::CardKind;
use rho_dealer::{Addressed as _, Claim};
use rho_frame::Row;
use rho_window::style::StyleClass;

use super::{ChatSystem, Event};
pub(crate) use crate::git::HINT;
pub(super) use crate::git::{GitAsks, Waiting};
use crate::git::{Heard, Tone};
use crate::{ThreadId, cards};

impl ChatSystem {
    pub(super) fn git_heard(&mut self, event: GitEvent, cx: &mut Context<Self>) {
        let name = self
            .hosts
            .get(&event.host)
            .map_or_else(|| event.host.to_string(), |slot| slot.name.clone());
        match self.git.heard(event, &name) {
            Heard::Changed => {
                cx.notify();
                self.frame.changed(cx);
            }
            Heard::Echo(words, tone) => {
                let class = match tone {
                    Tone::Important => StyleClass::SystemImportant,
                    Tone::Failed => StyleClass::StatusError,
                };
                self.frame.echo(words, class, cx)
            }
        }
    }

    /// The thread the user meets the agent behind a request in, once this
    /// window holds that thread ([`crate::git::ask_thread`]).
    fn ask_thread(&self, waiting: &Waiting, cx: &App) -> Option<ThreadId> {
        let host = self.hosts.get(&waiting.host)?.endpoint?;
        let chat = self.logs.get(&host)?;
        let agent = waiting.ask.request.agent?;
        let message = crate::git::ask_thread(chat, agent, |agent| {
            self.participant(host, agent, cx)?.parent
        })?;
        Some(ThreadId { host, message })
    }

    /// The requests that wait in `thread`, the oldest first: the one the
    /// thread's answers go to leads.
    pub(crate) fn asks_in(&self, thread: ThreadId, cx: &App) -> Vec<(u64, &Waiting)> {
        let mut asks: Vec<_> = self
            .git
            .iter()
            .filter(|(_, waiting)| self.ask_thread(waiting, cx) == Some(thread))
            .collect();
        asks.sort_by_key(|(id, waiting)| (waiting.ask.requested_at_ms, *id));
        asks
    }

    /// A thread with a request that waits is a card that says so, from
    /// when its oldest request was asked, whatever its mail says. Its mail
    /// still says what a reply in it settles.
    pub(super) fn git_claims(&self, claims: &mut Vec<Claim>, cx: &App) {
        let mut oldest: BTreeMap<ThreadId, (u64, &Waiting)> = BTreeMap::new();
        for (id, waiting) in self.git.iter() {
            let Some(thread) = self.ask_thread(waiting, cx) else {
                continue;
            };
            let entry = oldest.entry(thread).or_insert((id, waiting));
            if (waiting.ask.requested_at_ms, id) < (entry.1.ask.requested_at_ms, entry.0) {
                *entry = (id, waiting);
            }
        }
        for (thread, (id, waiting)) in oldest {
            let address = thread.address();
            let curve = Curve::Waiting {
                head_start: AGENT_BLOCKED_HEAD_START,
                since: waiting.since(),
            };
            let kind = CardKind::Approve(waiting.action());
            let cursor = format!("git/{id:016x}");
            match claims.iter_mut().find(|claim| claim.address == address) {
                Some(claim) => {
                    claim.curve = curve;
                    claim.kind = kind;
                    claim.cursor = format!("{}+{cursor}", claim.cursor);
                }
                None => {
                    let mut claim = Claim::new(address, curve, kind, cursor);
                    if let Some((title, context)) = self.thread_name(thread, cx) {
                        claim.title = title;
                        claim.context = context;
                    }
                    claims.push(claim);
                }
            }
        }
    }

    /// `approve` and `deny` on the oldest request in `thread`, when one
    /// waits.
    pub(super) fn git_verdicts(
        &mut self,
        thread: ThreadId,
        cx: &mut Context<Self>,
    ) -> Option<Vec<Row>> {
        let request = self.asks_in(thread, cx).first()?.0;
        let address = thread.address();
        let answer = |key, word, decision| {
            let chat = cx.entity();
            let address = address.clone();
            Row::run(key, word, move |frame, window, cx| {
                let seen = frame.card_seen(&address, cx);
                let said = chat.update(cx, |chat, cx| {
                    chat.answer_git(thread, request, decision, seen, cx)
                });
                frame.answered(&address, said, window, cx);
            })
        };
        Some(vec![
            answer("a", "approve", GitDecision::Approve),
            answer("x", "deny", GitDecision::Deny),
        ])
    }

    /// The user's word on `request` in `thread`, handed to its host. A
    /// denial carries what the thread's draft holds to its agents, as a
    /// reply that settles the thread through `seen`, and the draft empties.
    /// Says what the echo line reads.
    pub(super) fn answer_git(
        &mut self,
        thread: ThreadId,
        request: u64,
        decision: GitDecision,
        seen: Option<Seen>,
        cx: &mut Context<Self>,
    ) -> String {
        let mut words_sent = false;
        if matches!(decision, GitDecision::Deny) {
            let words = self.draft(thread.host, Some(thread.message)).to_owned();
            if !words.trim().is_empty() {
                let settles = seen.and_then(|seen| {
                    cards::answered(self.host_chat(thread.host)?, thread.message, seen)
                });
                self.reply(thread, settles, words, cx);
                self.set_draft(thread.host, Some(thread.message), String::new());
                cx.emit(Event::DraftSent(thread));
                words_sent = true;
            }
        }
        let hosts = &self.hosts;
        let mut said = self.git.answer(request, decision, |host| {
            hosts
                .get(&host)
                .map_or_else(|| host.to_string(), |slot| slot.name.clone())
        });
        if words_sent {
            said.push_str(" · your words went with it");
        }
        cx.notify();
        self.frame.changed(cx);
        said
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gpui::{Entity, TestAppContext, WindowHandle};
    use jiff::Timestamp;
    use rho_agent_hosts::HostId;
    use rho_agent_hosts::git::{GitAnswered, GitAsk, GitChange};
    use rho_agent_hosts::protocol::{
        GitIntent, GitPush, GitRefChange, GitRefUpdate, GitTransportRequest,
    };
    use rho_agent_types::{
        Address as Party, AgentId, AgentIdDomain, ChatEvent, ChatRecord, ChatSeq, ContentPart,
        EndpointId, MessageId, UnixMs, Voice,
    };
    use rho_frame::{Frame, System as _};

    use super::*;
    use crate::HostChat;

    /// A push that creates `refs` and says nothing more.
    pub(crate) fn push_to(refs: &[&str], agent: Option<AgentId>) -> GitTransportRequest {
        request(
            GitIntent::Push(GitPush {
                updates: refs
                    .iter()
                    .map(|reference| GitRefUpdate {
                        reference: (*reference).to_owned(),
                        change: GitRefChange::Create {
                            new: "1".repeat(40),
                        },
                    })
                    .collect(),
                commits: Vec::new(),
                commit_count: 0,
                diffs: Vec::new(),
                diff_cut: false,
            }),
            agent,
        )
    }

    fn request(intent: GitIntent, agent: Option<AgentId>) -> GitTransportRequest {
        GitTransportRequest {
            host: "github.com".to_owned(),
            port: 22,
            user: "git".to_owned(),
            repository: "acme/repo".to_owned(),
            intent,
            agent,
        }
    }

    const HOST: EndpointId = EndpointId([3; 32]);
    const LAB: HostId = HostId(7);
    const PROJECT: MessageId = MessageId(ChatSeq(1));
    /// The thread `worker` took up first, and `standing` too.
    const FLAKY: MessageId = MessageId(ChatSeq(3));

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &AgentIdDomain(0)).unwrap()
    }

    fn worker() -> AgentId {
        agent(1)
    }

    fn posted(seq: u64, parent: MessageId, from: Party, text: &str) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(1_760_000_000_000 + seq),
            event: ChatEvent::Posted {
                parent: Some(parent),
                retry_of: None,
                thread_reply: None,
                from,
                voice: Voice::Message,
                content: vec![ContentPart::Text { text: text.into() }],
            },
        }
    }

    fn joined(seq: u64, thread: MessageId, agent: AgentId) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(1_760_000_000_000 + seq),
            event: ChatEvent::Joined { thread, agent },
        }
    }

    struct World {
        window: WindowHandle<Frame>,
        mail: Entity<ChatSystem>,
        next: u64,
        _db: tempfile::TempDir,
    }

    /// The project `tide` on `lab`, where `worker` works on a flaky test.
    fn world(cx: &mut TestAppContext) -> World {
        let mut log = HostChat::default();
        log.tell(&ChatRecord {
            seq: ChatSeq(1),
            at: UnixMs(1_760_000_000_001),
            event: ChatEvent::Posted {
                parent: None,
                retry_of: None,
                thread_reply: None,
                from: Party::User,
                voice: Voice::Message,
                content: vec![ContentPart::Text {
                    text: "tide".into(),
                }],
            },
        });
        log.tell(&ChatRecord {
            seq: ChatSeq(2),
            at: UnixMs(1_760_000_000_002),
            event: ChatEvent::Project {
                project: rho_agent_types::ProjectId(PROJECT),
                config: rho_agent_types::ProjectConfig {
                    place: rho_agent_types::ProjectPlace::parse("~/src/tide").unwrap(),
                    mode: rho_agent_types::ProjectMode::One,
                    runtime: rho_agent_types::RuntimeLabel::default(),
                },
            },
        });
        log.tell(&posted(3, PROJECT, Party::User, "Flaky clock test"));
        log.tell(&joined(4, FLAKY, worker()));
        let (window, mail, db) = super::super::search_bench::fixture(cx, log);
        cx.update(|cx| {
            mail.update(cx, |chat, cx| {
                chat.streams(
                    LAB,
                    "lab",
                    Some(HOST),
                    &rho_agent_hosts::Link::detached(),
                    cx,
                );
            })
        });
        World {
            window,
            mail,
            next: 5,
            _db: db,
        }
    }

    impl World {
        fn tell(&mut self, cx: &mut TestAppContext, record: impl FnOnce(u64) -> ChatRecord) {
            let record = record(self.next);
            self.next += 1;
            self.mail.update(cx, |chat, cx| {
                chat.logs.get_mut(&HOST).unwrap().tell(&record);
                chat.changed(HOST, cx);
            });
            cx.run_until_parked();
        }

        /// The host says `request` waits, asked `ago` minutes back; the
        /// answer arrives at what this returns.
        fn asks(
            &self,
            cx: &mut TestAppContext,
            id: u64,
            request: GitTransportRequest,
            ago: i64,
        ) -> GitAnswered {
            let at = Timestamp::now() - jiff::SignedDuration::from_mins(ago);
            let (ask, answered) = GitAsk::for_test(id, request, at.as_millisecond() as u64);
            self.hears(cx, GitChange::Asked(ask));
            answered
        }

        fn hears(&self, cx: &mut TestAppContext, change: GitChange) {
            self.mail.update(cx, |chat, cx| {
                chat.git_heard(GitEvent { host: LAB, change }, cx)
            });
            cx.run_until_parked();
        }

        /// The hand as `heading · label`.
        fn hand(&self, cx: &mut TestAppContext) -> Vec<String> {
            cx.run_until_parked();
            self.window
                .update(cx, |frame, _, _| {
                    frame
                        .hand()
                        .cards
                        .iter()
                        .map(|card| format!("{} · {}", card.heading(), card.label))
                        .collect()
                })
                .unwrap()
        }

        fn current(&self, cx: &mut TestAppContext) -> rho_dealer::Address {
            self.window
                .update(cx, |frame, _, _| frame.current_address().clone())
                .unwrap()
        }

        /// The text of the screen in view.
        fn screen(&self, cx: &mut TestAppContext) -> String {
            cx.run_until_parked();
            self.window
                .update(cx, |frame, _, cx| {
                    frame
                        .current_surface()
                        .editor(cx)
                        .unwrap()
                        .read(cx)
                        .text(cx)
                })
                .unwrap()
        }

        fn deal(&self, cx: &mut TestAppContext) {
            self.window
                .update(cx, |frame, window, cx| frame.pull_card(window, cx))
                .unwrap();
            cx.run_until_parked();
        }

        /// `space`: the leader's rows over the screen in view.
        fn leader(&self, cx: &mut TestAppContext) -> Vec<(String, String)> {
            cx.dispatch_action(self.window.into(), rho_frame::keys::Leader);
            cx.run_until_parked();
            self.window
                .update(cx, |frame, _, _| frame.menu_rows())
                .unwrap()
        }

        /// `space` then `key`.
        fn press(&self, cx: &mut TestAppContext, key: &str) {
            assert!(!self.leader(cx).is_empty(), "the leader is open");
            cx.simulate_keystrokes(self.window.into(), key);
            cx.run_until_parked();
        }

        fn set_draft(&self, cx: &mut TestAppContext, thread: MessageId, text: &str) {
            self.mail.update(cx, |chat, _| {
                chat.set_draft(HOST, Some(thread), text.into())
            });
        }

        fn draft(&self, cx: &mut TestAppContext, thread: MessageId) -> String {
            self.mail
                .read_with(cx, |chat, _| chat.draft(HOST, Some(thread)).to_owned())
        }

        /// The words this device queued for the host under `thread`.
        fn sent(&self, cx: &mut TestAppContext, thread: MessageId) -> Vec<String> {
            self.mail.read_with(cx, |chat, _| {
                chat.local_under(HOST, Some(thread))
                    .iter()
                    .map(|outgoing| rho_agent_types::content_text(&outgoing.content))
                    .collect()
            })
        }
    }

    fn flaky() -> rho_dealer::Address {
        ThreadId {
            host: HOST,
            message: FLAKY,
        }
        .address()
    }

    /// An agent's push to `main` waits in the thread the agent works in:
    /// the thread is the card, `approve push · 5m`, and nothing pops up.
    /// Dealt, the thread shows what the push would do right below its
    /// draft, and the leader offers approve, deny and snooze, never done
    /// or mute; `space d` decides nothing.
    #[gpui::test]
    fn a_push_waits_in_the_thread_of_its_work(cx: &mut TestAppContext) {
        let world = world(cx);
        let mut answered = world.asks(cx, 0xa1, push_to(&["refs/heads/main"], Some(worker())), 5);
        assert_eq!(
            world.hand(cx),
            ["tide › Flaky clock test · approve push · 5m"]
        );
        assert_eq!(
            world.current(cx),
            Frame::desk_address(),
            "nothing popped up"
        );

        world.deal(cx);
        assert_eq!(world.current(cx), flaky());
        let screen = world.screen(cx);
        let lines: Vec<&str> = screen.lines().collect();
        // The worker is known by its id alone: the request names it by
        // the short tag, never the whole id.
        let label = format!("eng-{}", &worker().encoded()[..4]);
        assert_eq!(
            lines[..7],
            [
                "",
                "",
                &format!("{label} asks to push with your ssh login"),
                "repository ssh://github.com:22/acme/repo",
                "changes, from where the agent's repository last saw them",
                "  branch main  new at 11111111",
                "0 commits",
            ]
        );
        assert!(lines[7].starts_with("asked "));
        assert_eq!(lines[8], HINT);
        assert_eq!(
            lines[10], "Flaky clock test",
            "the thread's messages follow"
        );

        let keys = |rows: Vec<(String, String)>| {
            rows.into_iter()
                .map(|(key, word)| format!("{key} {word}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(world.leader(cx)),
            ["f places", "a approve", "x deny", "s snooze"]
        );
        cx.simulate_keystrokes(world.window.into(), "d");
        cx.run_until_parked();
        assert!(answered.try_recv().is_err(), "space d decides nothing");
        assert_eq!(world.hand(cx).len(), 1);
    }

    /// `space x` opens `deny push <draft>`, and `enter` refuses the push
    /// and sends what the draft holds to the thread's agents as a reply,
    /// empties the draft and deals on; with an empty draft it only refuses.
    /// Neither leaves anything to undo.
    #[gpui::test]
    fn deny_refuses_with_the_drafts_words_and_deals_on(cx: &mut TestAppContext) {
        let mut world = world(cx);
        world.tell(cx, |seq| posted(seq, PROJECT, Party::User, "Second idea"));
        let second = MessageId(ChatSeq(world.next - 1));
        world.tell(cx, |seq| joined(seq, second, agent(2)));
        let mut first = world.asks(cx, 0xa1, push_to(&["refs/heads/main"], Some(worker())), 5);
        let mut other = world.asks(cx, 0xb2, push_to(&["refs/tags/v1"], Some(agent(2))), 1);
        let words = "Push a branch and open a PR instead.";
        world.set_draft(cx, FLAKY, words);

        world.deal(cx);
        assert_eq!(world.current(cx), flaky());
        world.press(cx, "x");
        assert!(
            first.try_recv().is_err(),
            "nothing refused before enter confirms"
        );
        let prompt = world
            .window
            .update(cx, |frame, _, cx| {
                frame.minibuffer_mut().map(|prompt| prompt.input(cx))
            })
            .unwrap();
        assert_eq!(
            prompt.as_deref(),
            Some("deny push Push a branch and open a PR instead.")
        );
        cx.simulate_keystrokes(world.window.into(), "enter");
        cx.run_until_parked();
        assert_eq!(first.try_recv(), Ok(GitDecision::Deny));
        assert_eq!(world.sent(cx, FLAKY), [words]);
        assert_eq!(world.draft(cx, FLAKY), "");
        assert!(!world.screen(cx).starts_with(words), "the draft is empty");
        let second_thread = ThreadId {
            host: HOST,
            message: second,
        }
        .address();
        assert_eq!(world.current(cx), second_thread, "the next card is dealt");

        world.press(cx, "x");
        assert!(
            other.try_recv().is_err(),
            "nothing refused before enter confirms"
        );
        cx.simulate_keystrokes(world.window.into(), "enter");
        cx.run_until_parked();
        assert_eq!(other.try_recv(), Ok(GitDecision::Deny));
        assert_eq!(world.sent(cx, second), Vec::<String>::new());
        assert!(world.hand(cx).is_empty());
        assert_eq!(world.current(cx), Frame::desk_address());
        assert!(
            !world.leader(cx).iter().any(|(key, _)| key == "u"),
            "nothing to undo"
        );
    }

    /// `space a` hands the approval to the host and deals on; the draft
    /// stays for later.
    #[gpui::test]
    fn approve_answers_the_host_and_keeps_the_draft(cx: &mut TestAppContext) {
        let world = world(cx);
        let mut main = world.asks(cx, 0xa1, push_to(&["refs/heads/main"], Some(worker())), 5);
        world.set_draft(cx, FLAKY, "Half an answer");
        world.deal(cx);
        world.press(cx, "a");
        assert_eq!(main.try_recv(), Ok(GitDecision::Approve));
        assert_eq!(world.draft(cx, FLAKY), "Half an answer");
        assert_eq!(world.sent(cx, FLAKY), Vec::<String>::new());
        assert!(world.hand(cx).is_empty());
        assert_eq!(world.current(cx), Frame::desk_address());
    }

    /// A reply in a thread whose push waits settles the message it
    /// answers and leaves the push waiting; answering the push then puts
    /// the card away.
    #[gpui::test]
    fn a_reply_leaves_the_push_waiting(cx: &mut TestAppContext) {
        let mut world = world(cx);
        world.tell(cx, |seq| {
            posted(seq, FLAKY, Party::Agent(worker()), "Shall I push it?")
        });
        assert_eq!(world.hand(cx).len(), 1);
        let mut main = world.asks(cx, 0xa1, push_to(&["refs/heads/main"], Some(worker())), 5);
        assert_eq!(
            world.hand(cx),
            ["tide › Flaky clock test · approve push · 5m"]
        );
        world.set_draft(cx, FLAKY, "Yes, once it is green.");
        world.deal(cx);
        cx.dispatch_action(world.window.into(), rho_frame::thread::SendMessage);
        cx.run_until_parked();
        assert_eq!(world.sent(cx, FLAKY), ["Yes, once it is green."]);
        assert!(main.try_recv().is_err(), "the reply decides nothing");
        assert_eq!(
            world.hand(cx),
            ["tide › Flaky clock test · approve push · 5m"],
            "the push still waits"
        );
        let said = world.mail.update(cx, |chat, cx| {
            chat.answer_git(
                ThreadId {
                    host: HOST,
                    message: FLAKY,
                },
                0xa1,
                GitDecision::Approve,
                None,
                cx,
            )
        });
        assert_eq!(said, "approved: push branch main to github.com/acme/repo");
        assert_eq!(
            world.hand(cx),
            Vec::<String>::new(),
            "the reply settled the message"
        );
    }

    /// A request shows once the window knows the thread its agent works
    /// in, and an agent that took up another idea asks in that one. A
    /// request that ends takes its card and its lines with it; a host whose
    /// stream goes takes every request it asked.
    #[gpui::test]
    fn a_request_shows_in_the_thread_its_agent_works_in_until_it_ends(cx: &mut TestAppContext) {
        let mut world = world(cx);
        let _early = world.asks(cx, 0xa1, push_to(&["refs/heads/main"], Some(agent(5))), 3);
        assert!(world.hand(cx).is_empty(), "no thread shows it yet");
        world.tell(cx, |seq| joined(seq, FLAKY, agent(5)));
        assert_eq!(
            world.hand(cx),
            ["tide › Flaky clock test · approve push · 3m"]
        );
        // The standing agent took up the next idea: its next push asks
        // there.
        world.tell(cx, |seq| posted(seq, PROJECT, Party::User, "Next idea"));
        let next = MessageId(ChatSeq(world.next - 1));
        world.tell(cx, |seq| joined(seq, next, worker()));
        let _later = world.asks(cx, 0xb2, request(GitIntent::Fetch, Some(worker())), 1);
        assert_eq!(
            world.hand(cx),
            [
                "tide › Flaky clock test · approve push · 3m",
                "tide › Next idea · approve fetch · 1m",
            ]
        );
        world.deal(cx);
        assert!(world.screen(cx).contains("asks to push"));
        world.hears(cx, GitChange::Ended { request_id: 0xa1 });
        assert!(!world.screen(cx).contains("asks to push"), "its lines went");
        assert_eq!(world.hand(cx), ["tide › Next idea · approve fetch · 1m"]);
        world.hears(cx, GitChange::Lost);
        assert!(world.hand(cx).is_empty());
    }

    /// A tool that wakes an agent opens a root of its own, which only
    /// agents see (`rho debug send-message`, as the deployer does), and
    /// the agent joins it. That join is its latest, but its push still
    /// waits in the thread the user talks to it in: it did not wait
    /// unseen, where no thread could show it.
    #[gpui::test]
    fn a_push_after_an_agent_only_wake_waits_in_the_users_thread(cx: &mut TestAppContext) {
        let mut world = world(cx);
        world.tell(cx, |seq| ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(1_760_000_000_000 + seq),
            event: ChatEvent::Posted {
                parent: None,
                retry_of: None,
                thread_reply: None,
                from: Party::User,
                voice: Voice::Message,
                content: vec![ContentPart::Text {
                    text: "Latest main is live".into(),
                }],
            },
        });
        let wake = MessageId(ChatSeq(world.next - 1));
        world.tell(cx, |seq| joined(seq, wake, worker()));
        let _answered = world.asks(cx, 0xd1, push_to(&["refs/heads/main"], Some(worker())), 2);
        assert_eq!(
            world.hand(cx),
            ["tide › Flaky clock test · approve push · 2m"]
        );
        // Back in a thread the user sees, the agent's latest join leads.
        world.tell(cx, |seq| posted(seq, PROJECT, Party::User, "Next idea"));
        let next = MessageId(ChatSeq(world.next - 1));
        world.tell(cx, |seq| joined(seq, next, worker()));
        assert_eq!(world.hand(cx), ["tide › Next idea · approve push · 2m"]);
    }

    /// A push from an agent another agent made, which works in their own
    /// words to each other, waits in the thread of the work it helps: the
    /// user is never dealt the agents' own words, so it would strand there.
    /// A thread the user muted keeps a push that comes later silent until
    /// it is unmuted.
    #[gpui::test]
    fn a_child_agents_push_waits_in_the_thread_of_the_work_it_helps(cx: &mut TestAppContext) {
        let mut world = world(cx);
        let (child, grandchild) = (agent(2), agent(3));
        // The worker briefs its child in their own words, under the
        // project, and the child briefs one of its own.
        let brief = |seq, from, to| ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(1_760_000_000_000 + seq),
            event: ChatEvent::Posted {
                parent: Some(PROJECT),
                retry_of: None,
                thread_reply: None,
                from: Party::Agent(from),
                voice: Voice::ToAgent(to),
                content: vec![ContentPart::Text {
                    text: "Look into the clock".into(),
                }],
            },
        };
        world.tell(cx, |seq| brief(seq, worker(), child));
        let to_child = MessageId(ChatSeq(world.next - 1));
        world.tell(cx, |seq| joined(seq, to_child, child));
        world.tell(cx, |seq| brief(seq, child, grandchild));
        let to_grandchild = MessageId(ChatSeq(world.next - 1));
        world.tell(cx, |seq| joined(seq, to_grandchild, grandchild));
        world.mail.update(cx, |chat, _| {
            chat.set_participants(std::rc::Rc::new(move |_, agent, _| {
                Some(super::super::Participant {
                    label: agent.encoded(),
                    code: agent.encoded(),
                    runtime: None,
                    created_at: None,
                    doing: None,
                    stopped_because: None,
                    parent: match agent {
                        agent if agent == child => Some(worker()),
                        agent if agent == grandchild => Some(child),
                        _ => None,
                    },
                })
            }))
        });
        let mut answered = world.asks(cx, 0xc1, push_to(&["refs/heads/main"], Some(grandchild)), 4);
        assert_eq!(
            world.hand(cx),
            ["tide › Flaky clock test · approve push · 4m"],
            "the push bubbles up to the user's thread"
        );
        world.deal(cx);
        assert_eq!(world.current(cx), flaky());
        let label = format!("eng-{}", &grandchild.encoded()[..4]);
        assert!(
            world
                .screen(cx)
                .contains(&format!("{label} asks to push with your ssh login")),
            "it says which agent asks"
        );
        world.press(cx, "a");
        assert_eq!(answered.try_recv(), Ok(GitDecision::Approve));
        assert!(world.hand(cx).is_empty());

        // Muted, the thread deals nothing, a later push included.
        world
            .window
            .update(cx, |frame, window, cx| frame.open(flaky(), window, cx))
            .unwrap();
        world.press(cx, "m");
        let _later = world.asks(cx, 0xc2, push_to(&["refs/heads/main"], Some(child)), 1);
        assert!(world.hand(cx).is_empty(), "the muted thread stays silent");
    }

    /// A request from outside every agent's work has no thread to show in:
    /// the window refuses it at once and says so.
    #[gpui::test]
    fn a_request_from_outside_every_agent_is_refused(cx: &mut TestAppContext) {
        let world = world(cx);
        let mut answered = world.asks(cx, 0xa1, push_to(&["refs/heads/main"], None), 1);
        assert_eq!(answered.try_recv(), Ok(GitDecision::Deny));
        assert!(world.hand(cx).is_empty());
    }
}
