//! A thread's start is chosen here, on the host that owns its labels,
//! not on any device (`agents.a new thread starts the work automatically`):
//! the user's opening words join every swarm a label among them names, or
//! start one fresh agent where a label or directive says. One gate orders
//! starts and label changes, so two devices cannot both start one thread
//! or register one name twice.

use std::sync::Arc;

use anyhow::{Context as _, anyhow};
use camino::{Utf8Path, Utf8PathBuf};
use rho_agent_types::{
    Address, AgentId, ContentPart, Directives, LabelBinding, LabelName, MessageId,
    RuntimeCatalogue, RuntimeLabel, UnixMs, WorksetId, WorksetKind, one_line,
};
use rho_agents_client::protocol::snippets::{self, Function};
use rho_chat::protocol::{RetryStart, StartThread, Started};

use super::AgentPool;
use crate::store::{
    LabelRead as _, LabelWrite as _, MailRead as _, MailWrite as _, NewMessage, StoreRead as _,
    StoreWrite as _,
};

/// Where a fresh agent works.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Workplace {
    /// A clone of a repository, in an isolated workset.
    Clone(String),
    /// A directory on the host, as it is.
    Dir(String),
    /// The isolated workset's own empty directory.
    Scratch,
}

impl Workplace {
    /// The place as a refusal names it.
    fn describe(&self) -> String {
        match self {
            Self::Clone(repo) => format!("a clone of {repo}"),
            Self::Dir(dir) => dir.clone(),
            Self::Scratch => "a scratch directory".to_owned(),
        }
    }
}

/// What a thread's labels and directives start: the swarms' agents, or a
/// fresh agent at a place on a runtime.
enum Plan {
    Join(Vec<AgentId>),
    Fresh {
        place: Workplace,
        runtime: RuntimeLabel,
    },
}

/// The agents the swarm labels among `labels` stand for.
fn swarms(labels: &[(LabelName, Option<LabelBinding>)]) -> Vec<AgentId> {
    let mut agents = Vec::new();
    for (_, binding) in labels {
        if let Some(LabelBinding::Swarm(agent)) = binding
            && !agents.contains(agent)
        {
            agents.push(*agent);
        }
    }
    agents
}

/// The plan for a thread carrying `labels` (with what each binds) whose
/// start named `directives`. A directive wins over what a label binds
/// (`StartThread::directives`), and within each a repository over a
/// directory.
fn plan(labels: &[(LabelName, Option<LabelBinding>)], directives: &Directives) -> Plan {
    let agents = swarms(labels);
    if !agents.is_empty() {
        return Plan::Join(agents);
    }
    let bound_repo = labels.iter().find_map(|(_, binding)| match binding {
        Some(LabelBinding::Repo(repo)) => Some(repo.clone()),
        _ => None,
    });
    let bound_dir = labels.iter().find_map(|(_, binding)| match binding {
        Some(LabelBinding::Dir(dir)) => Some(dir.clone()),
        _ => None,
    });
    let place = match (&directives.repo, &directives.dir) {
        (Some(repo), _) => Workplace::Clone(repo.clone()),
        (None, Some(dir)) => Workplace::Dir(dir.clone()),
        (None, None) => match (bound_repo, bound_dir) {
            (Some(repo), _) => Workplace::Clone(repo),
            (None, Some(dir)) => Workplace::Dir(dir),
            (None, None) => Workplace::Scratch,
        },
    };
    Plan::Fresh {
        place,
        runtime: directives.model.clone().unwrap_or_default(),
    }
}

/// The label `:repo <repo>` is kept as for next time: the one that binds
/// it already, else its basename, else `org/name` when another label that
/// binds a workspace or swarm has the basename. A plain tag of the name
/// becomes the repository's label. `None` when every name is taken.
fn repo_label(repo: &str, held: &[(LabelName, LabelBinding)]) -> Option<(LabelName, bool)> {
    let repo = repo.trim();
    if let Some((name, _)) = held
        .iter()
        .find(|(_, binding)| *binding == LabelBinding::Repo(repo.to_owned()))
    {
        return Some((name.clone(), false));
    }
    LabelName::of_repository(repo).into_iter().find_map(|name| {
        match held.iter().find(|(held, _)| *held == name) {
            None | Some((_, LabelBinding::Tag)) => Some((name, true)),
            Some(_) => None,
        }
    })
}

/// The labels a thread carries with what each binds now.
fn bound(read: &rho_db::ReadTxn, labels: &[LabelName]) -> Vec<(LabelName, Option<LabelBinding>)> {
    labels
        .iter()
        .map(|label| (label.clone(), read.label(label)))
        .collect()
}

/// `held` with `more` after it, each once.
fn with(held: Vec<LabelName>, more: &[LabelName]) -> Vec<LabelName> {
    let mut labels = held;
    for label in more {
        if !labels.contains(label) {
            labels.push(label.clone());
        }
    }
    labels
}

impl AgentPool {
    /// The user's opening words as a new thread, and the work they start.
    /// A resend under the same `client_id` is the same thread and starts
    /// nothing more.
    pub async fn start_thread(self: &Arc<Self>, start: StartThread) -> anyhow::Result<Started> {
        let _gate = self.starts.lock().await;
        let posted = {
            let read = self.db.read();
            let posted = read.posted_by_client(start.client_id);
            if let Some(thread) = posted
                && read.start_done(thread)
            {
                return Ok(Started {
                    thread,
                    registered: registered(&read, &start.directives),
                });
            }
            posted
        };
        let mut write = self.db.write().await;
        let at = UnixMs::now();
        let thread = write.post_user_start(at, None, None, start.content, start.client_id)?;
        if posted.is_none() {
            write.record_start(thread, &start.directives);
            let labels = with(write.held_thread_labels(thread), &start.labels);
            write.tag(at, thread, labels)?;
        }
        write.commit();
        self.consider_naming(thread);
        self.run_start(thread, thread, posted.is_some(), &start.host_label)
            .await?;
        Ok(Started {
            thread,
            registered: registered(&self.db.read(), &start.directives),
        })
    }

    /// A reply to a start the host refused, which starts the thread again
    /// with the reply's directives over the start's, one by one. A newly
    /// started agent reads the thread's opening words, then the reply's.
    pub async fn retry_start(self: &Arc<Self>, retry: RetryStart) -> anyhow::Result<MessageId> {
        let _gate = self.starts.lock().await;
        let (thread, posted) = {
            let read = self.db.read();
            let stop = read
                .message(retry.failed_start)
                .filter(|stop| stop.from == Address::StartFailed)
                .context("a retry answers a refused start")?;
            let thread = read.root_of(stop.id).context("no such thread")?;
            anyhow::ensure!(
                read.mail_thread(&stop) == thread,
                "the refused start is not in its thread"
            );
            let posted = read.posted_by_client(retry.client_id);
            if let Some(message) = posted
                && read.start_done(message)
            {
                return Ok(message);
            }
            // A device that has not seen the start run yet may still
            // answer its old stop; the thread's agents take replies.
            let origin = format!("chat:{}", thread.0.0);
            anyhow::ensure!(
                posted.is_some()
                    || (read.members_under(Some(thread)).is_empty()
                        && !read
                            .agents()
                            .into_iter()
                            .any(|(_, head)| { head.spec.props.get("origin") == Some(&origin) })),
                "the thread's start ran; a reply goes to its agents"
            );
            (thread, posted)
        };
        let mut write = self.db.write().await;
        let at = UnixMs::now();
        let message = write.post_user_start(
            at,
            Some(thread),
            Some(retry.failed_start),
            retry.content,
            retry.client_id,
        )?;
        if posted.is_none() {
            let held = self.db.read().start_directives(thread).unwrap_or_default();
            write.record_start(thread, &held.overridden_by(&retry.directives));
            let labels = with(write.held_thread_labels(thread), &retry.labels);
            write.tag(at, thread, labels)?;
        }
        write.commit();
        self.run_start(thread, message, posted.is_some(), &retry.host_label)
            .await?;
        Ok(message)
    }

    /// Starts the work of `thread` for `attempt`, its opening words or a
    /// retry's, by the labels it carries and its start's directives now,
    /// and marks the attempt done. `resumed`: an earlier try posted the
    /// attempt and was lost before it was done.
    async fn run_start(
        self: &Arc<Self>,
        thread: MessageId,
        attempt: MessageId,
        resumed: bool,
        host_label: &str,
    ) -> anyhow::Result<()> {
        let (plan, directives, gone) = {
            let read = self.db.read();
            let directives = read.start_directives(thread).unwrap_or_default();
            let labels = bound(&read, &read.thread_labels(thread));
            // A swarm whose agent was deleted cannot take the thread.
            let gone = labels.iter().find_map(|(label, binding)| match binding {
                Some(LabelBinding::Swarm(agent)) if read.agent(*agent).is_none() => {
                    Some(label.clone())
                }
                _ => None,
            });
            (plan(&labels, &directives), directives, gone)
        };
        if let Some(label) = gone {
            let mut write = self.db.write().await;
            let place = format!(":{label}");
            self.refuse(
                &mut write,
                thread,
                &place,
                host_label,
                "its agent was deleted",
            )?;
            write.complete_start(attempt);
            write.commit();
            return Ok(());
        }
        let words = |write: &mut rho_db::WriteTxn, agent: AgentId| {
            write.deliver(agent, thread);
            if attempt != thread {
                write.deliver(agent, attempt);
            }
        };
        let (place, runtime) = match plan {
            Plan::Join(agents) => {
                let mut write = self.db.write().await;
                let at = UnixMs::now();
                for &agent in &agents {
                    write.join(at, thread, agent)?;
                    words(&mut write, agent);
                }
                write.complete_start(attempt);
                write.commit();
                for agent in agents {
                    self.wake_agent(agent).await;
                }
                return Ok(());
            }
            Plan::Fresh { place, runtime } => (place, runtime),
        };
        let started = if RuntimeCatalogue::host().choice(&runtime).is_none() {
            Err(anyhow!("the host has no model {runtime}"))
        } else {
            self.start_fresh_agent(thread, &place, &runtime, resumed)
                .await
        };
        let mut write = self.db.write().await;
        let at = UnixMs::now();
        match started {
            Ok(agent) => {
                words(&mut write, agent);
                if let Some(repo) = &directives.repo {
                    let held = write.held_labels();
                    if let Some((label, new)) = repo_label(repo, &held) {
                        if new {
                            write.set_label(
                                at,
                                &label,
                                Some(LabelBinding::Repo(repo.trim().into())),
                            );
                        }
                        let labels = with(write.held_thread_labels(thread), &[label]);
                        write.tag(at, thread, labels)?;
                    }
                }
                write.complete_start(attempt);
                write.commit();
                self.wake_agent(agent).await;
            }
            Err(error) => {
                let error = format!("{error:#}");
                self.refuse(&mut write, thread, &place.describe(), host_label, &error)?;
                write.complete_start(attempt);
                write.commit();
            }
        }
        Ok(())
    }

    /// The stop a refused start leaves in its thread
    /// (`agents.a refused start leaves a message`): the place and the host
    /// it could not use, and how a reply retries.
    fn refuse(
        &self,
        write: &mut rho_db::WriteTxn,
        thread: MessageId,
        place: &str,
        host_label: &str,
        error: &str,
    ) -> anyhow::Result<()> {
        self.write_start_failure(
            write,
            thread,
            format!(
                "failed · did not start · {place} on {}: {}\n\nreply with a corrected :repo, :dir, :model or :host to retry",
                one_line(host_label),
                one_line(error),
            ),
        )
    }

    /// The agent `thread` starts, in a fresh workset at `place`. A start
    /// resumed after a lost receipt finds the agent an earlier try made.
    async fn start_fresh_agent(
        self: &Arc<Self>,
        thread: MessageId,
        place: &Workplace,
        runtime: &RuntimeLabel,
        resumed: bool,
    ) -> anyhow::Result<AgentId> {
        let origin = format!("chat:{}", thread.0.0);
        if resumed
            && let Some((agent, _)) = self
                .db
                .read()
                .agents()
                .into_iter()
                .find(|(_, head)| head.spec.props.get("origin") == Some(&origin))
        {
            return Ok(agent);
        }
        let function = Function::default();
        let (kind, code) = match place {
            Workplace::Clone(repo) => (
                WorksetKind::Isolated,
                snippets::new_agent_on(&function, Utf8Path::new(repo), "", runtime, Some(thread)),
            ),
            Workplace::Dir(dir) => {
                let cwd = host_path(dir)?;
                let code = snippets::new_agent_in(&function, &cwd, runtime, Some(thread));
                (WorksetKind::Host { cwd }, code)
            }
            // An isolated workset's own directory is its `/src`.
            Workplace::Scratch => (
                WorksetKind::Isolated,
                snippets::new_agent_in(&function, Utf8Path::new("/src"), runtime, Some(thread)),
            ),
        };
        let (_, evaluated) = self.create_workset(kind, code).await?;
        evaluated.agent.ok_or_else(|| {
            anyhow!(
                "{}",
                evaluated
                    .error
                    .as_deref()
                    .map(last_error)
                    .unwrap_or("no agent was created")
            )
        })
    }

    /// Hands a swarm's or a new agent its words: stop unloads a persistent
    /// agent rather than deleting it, and delivery brings that same
    /// identity back.
    async fn wake_agent(self: &Arc<Self>, agent: AgentId) {
        if let Err(error) = self.load(agent).await {
            eprintln!("rho-agent: loading {}: {error:#}", agent.encoded());
        }
    }

    /// The labels the user puts on a thread, whole: a swarm among the new
    /// ones joins it.
    pub async fn tag_thread(
        &self,
        thread: MessageId,
        labels: Vec<LabelName>,
    ) -> anyhow::Result<()> {
        let _gate = self.starts.lock().await;
        let mut write = self.db.write().await;
        tag_joining(&mut write, UnixMs::now(), thread, labels)?;
        write.commit();
        Ok(())
    }

    /// A label is called `to` from now on, on every thread that carries it.
    pub async fn rename_label(&self, from: LabelName, to: LabelName) -> anyhow::Result<()> {
        let _gate = self.starts.lock().await;
        let mut write = self.db.write().await;
        write.rename_label(UnixMs::now(), &from, &to)?;
        write.commit();
        Ok(())
    }

    /// A label the user makes: a plain tag, or one that binds a workspace
    /// or a standing agent as a swarm. A name taken is refused, as is a
    /// swarm whose agent the host does not have.
    pub async fn create_label(&self, name: LabelName, binding: LabelBinding) -> anyhow::Result<()> {
        LabelName::parse(name.as_str()).map_err(anyhow::Error::msg)?;
        let _gate = self.starts.lock().await;
        let mut write = self.db.write().await;
        anyhow::ensure!(
            write.held_label(&name).is_none(),
            "the label :{name} exists"
        );
        if let LabelBinding::Swarm(agent) = &binding {
            anyhow::ensure!(
                write.agent_head(*agent).is_some(),
                "no agent {}",
                agent.encoded()
            );
        }
        write.set_label(UnixMs::now(), &name, Some(binding));
        write.commit();
        Ok(())
    }

    /// A label is gone from the host and every thread. Its swarm's agent
    /// stays in the threads it joined.
    pub async fn remove_label(&self, name: LabelName) -> anyhow::Result<()> {
        let _gate = self.starts.lock().await;
        let mut write = self.db.write().await;
        anyhow::ensure!(write.held_label(&name).is_some(), "no label :{name}");
        write.set_label(UnixMs::now(), &name, None);
        write.commit();
        Ok(())
    }

    /// An agent's own new thread: its words as a root, carrying `labels`,
    /// which every swarm among them joins. The agent joins only if it asks.
    pub(super) async fn agent_start_thread(
        self: &Arc<Self>,
        workset: WorksetId,
        sender: AgentId,
        labels: Vec<LabelName>,
        content: Vec<ContentPart>,
    ) -> anyhow::Result<MessageId> {
        self.own_agent(workset, sender)?;
        let _gate = self.starts.lock().await;
        let mut write = self.db.write().await;
        let at = UnixMs::now();
        let thread = write.post(
            at,
            None,
            NewMessage {
                from: Address::Agent(sender),
                voice: rho_agent_types::Voice::Message,
                content,
            },
            None,
        )?;
        add_labels(&mut write, at, thread, &labels)?;
        super::mail::record_agent_post(&mut write, workset, at, sender, thread)?;
        write.commit();
        self.consider_naming(thread);
        Ok(thread)
    }
}

/// `labels` on the root of `thread` beside those it carries, each swarm
/// among them joining it, read through `write` so a thread it has just
/// posted counts. The agents that joined, which have not read what was
/// posted before.
pub(super) fn add_labels(
    write: &mut rho_db::WriteTxn,
    at: UnixMs,
    thread: MessageId,
    labels: &[LabelName],
) -> anyhow::Result<Vec<AgentId>> {
    let root = write.root_now(thread).context("no such thread")?;
    let labels = with(write.held_thread_labels(root), labels);
    tag_joining(write, at, root, labels)
}

/// Puts `labels` on the root `thread`, whole, and joins it to the agent
/// of each swarm among those it did not carry. The agents that joined.
fn tag_joining(
    write: &mut rho_db::WriteTxn,
    at: UnixMs,
    thread: MessageId,
    labels: Vec<LabelName>,
) -> anyhow::Result<Vec<AgentId>> {
    let held = write.held_thread_labels(thread);
    write.tag(at, thread, labels.clone())?;
    let added: Vec<_> = labels
        .into_iter()
        .filter(|label| !held.contains(label))
        .map(|label| {
            let binding = write.held_label(&label);
            (label, binding)
        })
        .collect();
    let agents = swarms(&added);
    for &agent in &agents {
        write.join(at, thread, agent)?;
    }
    Ok(agents)
}

/// The label `:repo` registered or reuses for `directives`, as a resent
/// start says it again.
fn registered(read: &rho_db::ReadTxn, directives: &Directives) -> Option<LabelName> {
    let repo = directives.repo.as_deref()?.trim();
    read.labels()
        .into_iter()
        .find(|(_, binding)| *binding == LabelBinding::Repo(repo.to_owned()))
        .map(|(name, _)| name)
}

/// A directory as the user wrote it, `~` for the host's home.
fn host_path(dir: &str) -> anyhow::Result<Utf8PathBuf> {
    let path = Utf8Path::new(dir.trim());
    Ok(match path.strip_prefix("~") {
        Ok(rest) => {
            let home = dirs::home_dir()
                .and_then(|dir| Utf8PathBuf::try_from(dir).ok())
                .context("the host home directory is unavailable")?;
            home.join(rest)
        }
        Err(_) => path.to_owned(),
    })
}

fn last_error(traceback: &str) -> &str {
    traceback
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(traceback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(name: &str) -> LabelName {
        LabelName::parse(name).unwrap()
    }

    fn repo(address: &str) -> LabelBinding {
        LabelBinding::Repo(address.into())
    }

    /// The basename first; `org/name` when a repository, directory or
    /// swarm label has it; the label that binds the repository already
    /// when there is one; a plain tag of the name gives way.
    #[test]
    fn a_repository_registers_the_first_free_name() {
        let tide = "git@github.com:org/tide.git";
        let other = "git@github.com:other-org/tide.git";
        assert_eq!(repo_label(tide, &[]), Some((label("tide"), true)));
        let held = [(label("tide"), repo(tide))];
        assert_eq!(repo_label(tide, &held), Some((label("tide"), false)));
        assert_eq!(
            repo_label(other, &held),
            Some((label("other-org/tide"), true))
        );
        let swarm = AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(7)).unwrap();
        for taken in [
            LabelBinding::Swarm(swarm),
            LabelBinding::Dir("/src/tide".into()),
        ] {
            let held = [(label("tide"), taken)];
            assert_eq!(repo_label(tide, &held), Some((label("org/tide"), true)));
        }
        assert_eq!(
            repo_label(tide, &[(label("tide"), LabelBinding::Tag)]),
            Some((label("tide"), true))
        );
        let full = [
            (label("tide"), repo(other)),
            (label("org/tide"), repo(other)),
        ];
        assert_eq!(repo_label(tide, &full), None);
        assert_eq!(
            repo_label("git@github.com:org/repo.git", &[]),
            Some((label("org/repo"), true)),
            "a reserved name is never registered"
        );
    }

    /// A swarm joins whatever else is named; else a directive wins over a
    /// label, and within each a repository over a directory.
    #[test]
    fn a_start_joins_swarms_or_starts_where_its_words_say() {
        let swarm = AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(7)).unwrap();
        let with_place = |labels: &[(&str, Option<LabelBinding>)], directives: &Directives| {
            let labels: Vec<_> = labels
                .iter()
                .map(|(name, binding)| (label(name), binding.clone()))
                .collect();
            match plan(&labels, directives) {
                Plan::Join(agents) => Err(agents),
                Plan::Fresh { place, runtime } => Ok((place, runtime.as_str().to_owned())),
            }
        };
        let rho = ("rho", Some(repo("git@github.com:org/rho.git")));
        let src = ("src", Some(LabelBinding::Dir("~/src".into())));
        let flaky = ("flaky", Some(LabelBinding::Tag));
        assert_eq!(
            with_place(
                &[
                    flaky.clone(),
                    ("roboman", Some(LabelBinding::Swarm(swarm))),
                    rho.clone()
                ],
                &Directives::default()
            ),
            Err(vec![swarm])
        );
        assert_eq!(
            with_place(&[src.clone(), rho.clone()], &Directives::default()),
            Ok((
                Workplace::Clone("git@github.com:org/rho.git".into()),
                "opus-high".into()
            ))
        );
        let dir = Directives {
            dir: Some("/tmp/x".into()),
            model: Some(RuntimeLabel::parse("sol-high").unwrap()),
            ..Directives::default()
        };
        assert_eq!(
            with_place(&[src.clone()], &dir),
            Ok((Workplace::Dir("/tmp/x".into()), "sol-high".into()))
        );
        assert_eq!(
            with_place(&[rho.clone()], &dir),
            Ok((Workplace::Dir("/tmp/x".into()), "sol-high".into())),
            "a :dir wins over a repository label"
        );
        let both = Directives {
            repo: Some("git@github.com:org/tide.git".into()),
            ..dir.clone()
        };
        assert_eq!(
            with_place(&[src.clone()], &both),
            Ok((
                Workplace::Clone("git@github.com:org/tide.git".into()),
                "sol-high".into()
            ))
        );
        assert_eq!(
            with_place(&[src.clone(), ("ghost", None)], &Directives::default()),
            Ok((Workplace::Dir("~/src".into()), "opus-high".into()))
        );
        assert_eq!(
            with_place(&[flaky], &Directives::default()),
            Ok((Workplace::Scratch, "opus-high".into()))
        );
    }
    /// An agent's new thread is posted and labelled in one write: the
    /// labels must find the root that write posted, before it commits
    /// (`agent_start_thread`), and a reply under it labels that root.
    #[tokio::test]
    async fn labels_land_on_a_thread_posted_in_the_same_write() {
        use rho_agent_types::{Address, ContentPart, Voice};

        use crate::store::{LabelRead as _, MailWrite as _, NewMessage, StoreWrite as _};

        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(dir.path().join("db"));
        let said = |text: &str| NewMessage {
            from: Address::User,
            voice: Voice::Message,
            content: vec![ContentPart::Text { text: text.into() }],
        };
        let mut write = db.write().await;
        write.init_store_tables();
        let at = UnixMs(5);
        let thread = write.post(at, None, said("Fix the clock"), None).unwrap();
        add_labels(&mut write, at, thread, &[label("lab")]).unwrap();
        let reply = write.post(at, Some(thread), said("more"), None).unwrap();
        add_labels(&mut write, at, reply, &[label("flaky")]).unwrap();
        assert!(
            add_labels(
                &mut write,
                at,
                MessageId(rho_agent_types::ChatSeq(999)),
                &[label("xx")]
            )
            .is_err(),
            "no message, no thread"
        );
        write.commit();
        assert_eq!(
            db.read().thread_labels(thread),
            vec![label("lab"), label("flaky")]
        );
    }
}
