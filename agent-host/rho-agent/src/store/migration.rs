//! The one-time move from projects to labels (`product/chat.md`, `bet Flat
//! threads with composable :labels`): before it, a host's roots were
//! projects and each thread hung under one; after it, every thread is a
//! root and carries the label its project became. It only appends to the
//! log, so every device folds the same result, and it loses nothing: an
//! anchor is deleted only once its threads have moved out from under it.
//! Remove it with its format hop.

use std::collections::{BTreeMap, BTreeSet};

use redb::TableDefinition;
use rho_agent_types::{
    Address, AgentId, ChatEvent, Directives, LabelBinding, LabelName, MessageId, ProjectConfig,
    ProjectMode, Revision, RuntimeLabel, UnixMs, Voice,
};
use rho_db::{Sen, WriteTxn};
use senax_encoder::{Decode, Encode};

use super::mail::{
    AGENT_MAIL_NAME, agent_mail_container, children_in, current_message, direct_pair_at, joined_on,
    log_in, mark_deleted, name_in,
};
use super::{LabelWrite as _, MailWrite as _};

/// The start receipts and the `in:` / `on:` choices of each idea, as the
/// host kept them beside the log. Sen's table type name is the unqualified
/// Rust name, so this opens the same rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
struct IdeaChoices {
    runtime: Option<RuntimeLabel>,
    mode: Option<ProjectMode>,
}

const STARTED: TableDefinition<u64, ()> = TableDefinition::new("mail_project_starts");
const CHOICES: TableDefinition<u64, Sen<IdeaChoices>> = TableDefinition::new("mail_idea_choices");
/// The project index, which the log holds the truth of.
const FOLDED: [&str; 3] = [
    "chat_projects",
    "project_standing_agents",
    "project_retired",
];

/// What the log said about one project.
#[derive(Default)]
struct Project {
    config: Option<ProjectConfig>,
    standing: Option<AgentId>,
    retired: bool,
}

/// Every project becomes a label named from its name: a `one`-mode
/// project's standing agent as a swarm, else its place as a repository or
/// directory, and a retired or deleted one as a plain tag. Each thread
/// under its anchor becomes a root carrying that label, with the agents
/// the anchor had joined, and the anchor is deleted. Agent mail under an
/// anchor or the old `Agent mail` root moves under the agent-mail
/// container, and the old root is deleted.
pub(crate) fn labels_from_projects(write: &mut WriteTxn, agents: &BTreeSet<AgentId>) {
    let at = UnixMs::now();
    let mut projects: BTreeMap<MessageId, Project> = BTreeMap::new();
    // Each anchor as it was posted: a deleted one is still named by it.
    let mut posted: BTreeMap<MessageId, rho_agent_types::Message> = BTreeMap::new();
    for record in log_in(write) {
        if let Some(message) = rho_agent_types::Message::from_record(&record) {
            posted.insert(message.id, message);
        }
        match record.event {
            ChatEvent::Project { project, config } => {
                projects.entry(project.0).or_default().config = Some(config);
            }
            ChatEvent::Standing { project, agent } => {
                projects.entry(project.0).or_default().standing = agent;
            }
            ChatEvent::Retired { project } => projects.entry(project.0).or_default().retired = true,
            _ => {}
        }
    }
    let started: BTreeSet<u64> = match write.try_open_table(STARTED) {
        Some(table) => table.iter().map(|(idea, _)| idea.value()).collect(),
        None => BTreeSet::new(),
    };
    let choices: BTreeMap<u64, IdeaChoices> = match write.try_open_table(CHOICES) {
        Some(table) => table
            .iter()
            .map(|(idea, choices)| (idea.value(), choices.value().into_owned()))
            .collect(),
        None => BTreeMap::new(),
    };

    let mut taken: BTreeSet<LabelName> = write
        .held_labels()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let mut agent_mail: Vec<MessageId> = Vec::new();
    for (anchor, project) in projects {
        let Some(config) = project.config else {
            continue;
        };
        let Some(root) = current_message(write, anchor) else {
            continue;
        };
        if root.parent.is_some() {
            continue;
        }
        let deleted = root.revision == Revision::Deleted;
        // A deleted anchor with nothing under it left nothing to carry,
        // which is also what an anchor this has moved already is.
        if deleted && children_in(write, Some(anchor)).is_empty() {
            continue;
        }
        let label = free_name(&name_in(write, &posted[&anchor]), &mut taken);
        let binding = match project.standing {
            _ if project.retired || deleted => LabelBinding::Tag,
            Some(agent) if config.mode == ProjectMode::One && agents.contains(&agent) => {
                LabelBinding::Swarm(agent)
            }
            _ if config.place.is_repository() => LabelBinding::Repo(config.place.0.clone()),
            _ => LabelBinding::Dir(config.place.0.clone()),
        };
        write.set_label(at, &label, Some(binding));
        let members: Vec<AgentId> = joined_on(write, anchor)
            .into_iter()
            .filter_map(|(agent, joined)| joined.then_some(agent))
            .collect();
        for thread in children_in(write, Some(anchor)) {
            if direct_pair_at(write, thread).is_some() {
                agent_mail.push(thread);
                continue;
            }
            write
                .reparent(at, thread, None)
                .expect("a thread moves out from under its anchor");
            write
                .tag(at, thread, vec![label.clone()])
                .expect("a root takes a label");
            let own = joined_on(write, thread);
            for &agent in &members {
                if own.iter().all(|(said, _)| *said != agent) {
                    write.join(at, thread, agent).expect("a root is a thread");
                }
            }
            let idea = thread.0.0;
            let runtime = choices
                .get(&idea)
                .and_then(|choices| choices.runtime.clone());
            if runtime.is_some() {
                let directives = Directives {
                    model: runtime,
                    ..Directives::default()
                };
                write.record_start(thread, &directives);
            }
        }
        if !deleted {
            mark_deleted(write, at, anchor);
        }
    }

    // The old container was a root the user could read as a thread.
    for root in children_in(write, None) {
        let Some(message) = current_message(write, root) else {
            continue;
        };
        if message.voice == Voice::Message
            && message.revision != Revision::Deleted
            && name_in(write, &message) == AGENT_MAIL_NAME
        {
            agent_mail.extend(children_in(write, Some(root)));
            mark_deleted(write, at, root);
        }
    }
    for conversation in agent_mail {
        let Some(Address::Agent(sender)) = current_message(write, conversation).map(|m| m.from)
        else {
            continue;
        };
        let container = agent_mail_container(write, at, sender)
            .expect("an agent can post the agent-mail container");
        write
            .reparent(at, conversation, Some(container))
            .expect("agent mail moves under its container");
    }

    for attempt in started {
        write.complete_start(MessageId(rho_agent_types::ChatSeq(attempt)));
    }
    for table in FOLDED
        .into_iter()
        .chain(["mail_project_starts", "mail_idea_choices"])
    {
        write.delete_table(table);
    }
}

/// A label for a project called `name` that no other label has: its name
/// in lowercase, with `-` for anything a label cannot hold, then `-2`,
/// `-3`… until it is free and no directive.
fn free_name(name: &str, taken: &mut BTreeSet<LabelName>) -> LabelName {
    let mut base = String::new();
    for c in name.trim().chars() {
        let c = c.to_ascii_lowercase();
        let c = if c.is_ascii_alphanumeric() || "_./".contains(c) {
            c
        } else {
            '-'
        };
        if !(c == '-' && base.ends_with('-')) {
            base.push(c);
        }
    }
    let base = base.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let base = if base.is_empty() { "project" } else { base };
    let name = (1..)
        .map(|n| match n {
            1 => base.to_owned(),
            n => format!("{base}-{n}"),
        })
        .filter_map(|name| LabelName::parse(&name).ok())
        .find(|name| !taken.contains(name))
        .expect("some suffix is free");
    taken.insert(name.clone());
    name
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{ContentPart, ProjectId, ProjectPlace};
    use rho_db::{ReadTxn, SenValue};

    use super::super::mail::is_agent_mail_container;
    use super::super::{LabelRead as _, MailRead as _, NewMessage, StoreWrite as _};
    use super::*;

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &rho_agent_types::AgentIdDomain(7)).unwrap()
    }

    fn label(name: &str) -> LabelName {
        LabelName::parse(name).unwrap()
    }

    fn post(
        write: &mut WriteTxn,
        parent: Option<MessageId>,
        from: Address,
        voice: Voice,
        text: &str,
    ) -> MessageId {
        write
            .post(
                UnixMs(1),
                parent,
                NewMessage {
                    from,
                    voice,
                    content: vec![ContentPart::Text { text: text.into() }],
                },
                None,
            )
            .unwrap()
    }

    /// A root and the `Project` event that made it one.
    fn project(write: &mut WriteTxn, name: &str, place: &str, mode: ProjectMode) -> MessageId {
        let anchor = post(write, None, Address::User, Voice::Message, name);
        super::super::log_event(
            write,
            ChatEvent::Project {
                project: ProjectId(anchor),
                config: ProjectConfig {
                    place: ProjectPlace(place.into()),
                    mode,
                    runtime: RuntimeLabel::default(),
                },
            },
        );
        anchor
    }

    fn roots(read: &ReadTxn) -> Vec<MessageId> {
        read.thread_messages(None, usize::MAX)
            .into_iter()
            .filter(|root| root.revision != Revision::Deleted)
            .map(|root| root.id)
            .collect()
    }

    /// Every case a project's log can hold moves once: names that collide,
    /// each binding, a tangent under a reply, agents the anchor had, agent
    /// mail in and out of the old container, a deleted anchor, and the
    /// start an idea had made. A second pass appends nothing.
    #[tokio::test]
    async fn every_project_becomes_a_label_and_every_thread_a_root_that_carries_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(dir.path().join("db"));
        let (a, b, c) = (agent(1), agent(2), agent(3));
        let mut write = db.write().await;
        write.init_store_tables();

        let tide = project(
            &mut write,
            "Tide",
            "git@github.com:org/tide.git",
            ProjectMode::PerIdea,
        );
        let tide_dir = project(&mut write, "tide!", "/src/tide", ProjectMode::One);
        let clock = project(&mut write, "Clock lab", "~/src/clock", ProjectMode::One);
        super::super::log_event(
            &mut write,
            ChatEvent::Standing {
                project: ProjectId(clock),
                agent: Some(a),
            },
        );
        let old = project(&mut write, "Old", "~/old", ProjectMode::PerIdea);
        super::super::log_event(
            &mut write,
            ChatEvent::Retired {
                project: ProjectId(old),
            },
        );
        let gone = project(&mut write, "Gone", "~/gone", ProjectMode::PerIdea);
        // A standing agent that no longer exists stands for nothing.
        let lost = project(&mut write, "Lost", "~/lost", ProjectMode::One);
        super::super::log_event(
            &mut write,
            ChatEvent::Standing {
                project: ProjectId(lost),
                agent: Some(agent(9)),
            },
        );

        let idea = post(
            &mut write,
            Some(tide),
            Address::User,
            Voice::Message,
            "audit retries",
        );
        let reply = post(
            &mut write,
            Some(idea),
            Address::Agent(b),
            Voice::Message,
            "found two",
        );
        let tangent = post(
            &mut write,
            Some(reply),
            Address::User,
            Voice::Message,
            "why two?",
        );
        write.join(UnixMs(1), tide, c).unwrap();
        let dir_idea = post(
            &mut write,
            Some(tide_dir),
            Address::User,
            Voice::Message,
            "tidy",
        );
        let clock_idea = post(
            &mut write,
            Some(clock),
            Address::User,
            Voice::Message,
            "tick",
        );
        write.join(UnixMs(1), clock_idea, a).unwrap();
        let old_idea = post(
            &mut write,
            Some(old),
            Address::User,
            Voice::Message,
            "done with",
        );
        let gone_idea = post(
            &mut write,
            Some(gone),
            Address::User,
            Voice::Message,
            "still mine",
        );
        mark_deleted(&mut write, UnixMs(1), gone);
        let lost_idea = post(
            &mut write,
            Some(lost),
            Address::User,
            Voice::Message,
            "orphan",
        );
        let peer = post(
            &mut write,
            Some(clock),
            Address::Agent(a),
            Voice::ToAgent(b),
            "brief",
        );
        let container = post(
            &mut write,
            None,
            Address::Agent(b),
            Voice::Message,
            AGENT_MAIL_NAME,
        );
        let loose = post(
            &mut write,
            Some(container),
            Address::Agent(b),
            Voice::ToAgent(c),
            "hi",
        );
        let plain = post(
            &mut write,
            None,
            Address::User,
            Voice::Message,
            "a root of its own",
        );

        write.open_table(STARTED).insert(idea.0.0, ());
        write.open_table(CHOICES).insert(
            idea.0.0,
            SenValue::borrowed(&IdeaChoices {
                runtime: Some(RuntimeLabel::parse("sol-high").unwrap()),
                mode: None,
            }),
        );
        labels_from_projects(&mut write, &[a, b, c].into());
        write.commit();

        let read = db.read();
        let mut labels = read.labels();
        labels.sort_by(|x, y| x.0.cmp(&y.0));
        assert_eq!(
            labels,
            [
                (label("clock-lab"), LabelBinding::Swarm(a)),
                (label("gone"), LabelBinding::Tag),
                (label("lost"), LabelBinding::Dir("~/lost".into())),
                (label("old"), LabelBinding::Tag),
                (
                    label("tide"),
                    LabelBinding::Repo("git@github.com:org/tide.git".into())
                ),
                (label("tide-2"), LabelBinding::Dir("/src/tide".into())),
            ]
        );
        for (thread, carries) in [
            (idea, "tide"),
            (dir_idea, "tide-2"),
            (clock_idea, "clock-lab"),
            (old_idea, "old"),
            (gone_idea, "gone"),
            (lost_idea, "lost"),
        ] {
            assert_eq!(
                read.message(thread).unwrap().parent,
                None,
                "#{}",
                thread.0.0
            );
            assert_eq!(read.thread_labels(thread), [label(carries)]);
        }
        assert_eq!(read.message(reply).unwrap().parent, Some(idea));
        assert_eq!(read.message(tangent).unwrap().parent, Some(reply));
        assert_eq!(read.members_under(Some(idea)), [c]);
        assert_eq!(read.members_under(Some(clock_idea)), [a]);
        assert_eq!(
            read.start_directives(idea),
            Some(Directives {
                model: Some(RuntimeLabel::parse("sol-high").unwrap()),
                ..Directives::default()
            })
        );
        assert!(read.start_done(idea));
        assert_eq!(read.start_directives(dir_idea), None);
        assert!(!read.start_done(dir_idea));
        for anchor in [tide, tide_dir, clock, old, gone, lost, container] {
            assert_eq!(read.message(anchor).unwrap().revision, Revision::Deleted);
        }

        // One new container holds the agent mail, and every other live
        // root is a thread.
        let (containers, threads): (Vec<_>, Vec<_>) = roots(&read).into_iter().partition(|root| {
            let root = read.message(*root).unwrap();
            is_agent_mail_container(root.from, root.voice)
        });
        let [new_container] = containers[..] else {
            panic!("one container: {containers:?}");
        };
        assert_eq!(read.message(peer).unwrap().parent, Some(new_container));
        assert_eq!(read.message(loose).unwrap().parent, Some(new_container));
        let mut expected = vec![
            idea, dir_idea, clock_idea, old_idea, gone_idea, lost_idea, plain,
        ];
        expected.sort();
        assert_eq!(threads, expected);
        assert!(!read.has_table("mail_project_starts"));
        assert!(!read.has_table("mail_idea_choices"));
        let head = read.mail_head();
        drop(read);

        let mut write = db.write().await;
        labels_from_projects(&mut write, &[a, b, c].into());
        write.commit();
        assert_eq!(db.read().mail_head(), head, "a second pass appends nothing");
    }

    #[test]
    fn a_project_name_becomes_a_free_label() {
        let mut taken = BTreeSet::new();
        let mut name = |text| free_name(text, &mut taken).as_str().to_owned();
        assert_eq!(name("Tide"), "tide");
        assert_eq!(name("tide!"), "tide-2");
        assert_eq!(name("  NAPI socket   strategy "), "napi-socket-strategy");
        assert_eq!(name("Repo"), "repo-2");
        assert_eq!(name("été"), "t-2", "one letter is no name");
        assert_eq!(name("🙂"), "project");
        assert_eq!(name("org/Tide.rs"), "org/tide.rs");
    }
}
