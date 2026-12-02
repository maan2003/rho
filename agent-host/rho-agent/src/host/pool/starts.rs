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
    LabelRead as _, LabelWrite as _, MailRead as _, MailWrite as _, NewMessage, RunningStart,
    StoreRead as _, StoreWrite as _,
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
    if let Some((name, _)) = held.iter().find(|(_, binding)| binds(binding, repo)) {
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

/// The labels `labels` with what each binds now, read through `write`.
fn bound_now(
    write: &mut rho_db::WriteTxn,
    labels: &[LabelName],
) -> Vec<(LabelName, Option<LabelBinding>)> {
    labels
        .iter()
        .map(|label| (label.clone(), write.held_label(label)))
        .collect()
}

/// Whether `binding` is a workspace: a repository or a directory.
fn is_workspace(binding: &Option<LabelBinding>) -> bool {
    matches!(binding, Some(LabelBinding::Repo(_) | LabelBinding::Dir(_)))
}

/// What a retry starts from: the start's directives and the thread's
/// labels (`held`, `carried`), with the retry's (`over`, `named`) in their
/// place. A thread works in one workspace, so a retry that names one, by
/// `:repo`, `:dir` or a workspace label, replaces the start's whole: its
/// `:repo` and `:dir` and the workspace labels the thread carried. Its
/// `:model` replaces the start's on its own, and every other label is
/// added.
fn retried(
    held: &Directives,
    carried: &[(LabelName, Option<LabelBinding>)],
    over: &Directives,
    named: &[(LabelName, Option<LabelBinding>)],
) -> (Directives, Vec<LabelName>) {
    let by_label = named.iter().any(|(_, binding)| is_workspace(binding));
    let workspace = by_label || over.repo.is_some() || over.dir.is_some();
    let mut directives = held.overridden_by(over);
    if by_label && over.repo.is_none() && over.dir.is_none() {
        directives.repo = None;
        directives.dir = None;
    }
    let kept: Vec<LabelName> = carried
        .iter()
        .filter(|(_, binding)| !(workspace && is_workspace(binding)))
        .map(|(label, _)| label.clone())
        .collect();
    let named: Vec<LabelName> = named.iter().map(|(label, _)| label.clone()).collect();
    (directives, with(kept, &named))
}

impl AgentPool {
    /// The user's opening words as a new thread, and the work they start.
    /// The answer comes once the words are logged; the work starts after
    /// it, outside the gate, so a slow clone holds up no other start,
    /// label change or reply. A resend under the same `client_id` is the
    /// same thread and starts nothing more.
    pub async fn start_thread(self: &Arc<Self>, start: StartThread) -> anyhow::Result<Started> {
        let thread = {
            let _gate = self.starts.lock().await;
            match self.db.read().posted_by_client(start.client_id) {
                Some(thread) => thread,
                None => {
                    let mut write = self.db.write().await;
                    let at = UnixMs::now();
                    let thread =
                        write.post_user_start(at, None, None, start.content, start.client_id)?;
                    write.record_start(thread, &start.directives);
                    let labels = with(write.held_thread_labels(thread), &start.labels);
                    write.tag(at, thread, labels)?;
                    let attempt = RunningStart {
                        thread,
                        attempt: thread,
                        host_label: start.host_label,
                    };
                    write.begin_start(&attempt);
                    write.commit();
                    self.consider_naming(thread);
                    self.spawn_start(attempt);
                    thread
                }
            }
        };
        Ok(Started { thread })
    }

    /// A reply to a start the host refused, which starts the thread again
    /// with the reply's directives over the start's (a workspace, `:repo`
    /// or `:dir`, in place of the start's). A newly started agent reads the
    /// thread's opening words, then the reply's. As a start, it is answered
    /// once logged.
    pub async fn retry_start(self: &Arc<Self>, retry: RetryStart) -> anyhow::Result<MessageId> {
        let _gate = self.starts.lock().await;
        let thread = {
            let read = self.db.read();
            if let Some(message) = read.posted_by_client(retry.client_id) {
                return Ok(message);
            }
            let stop = read
                .message(retry.failed_start)
                .filter(|stop| stop.from == Address::StartFailed)
                .context("a retry answers a refused start")?;
            let thread = read.root_of(stop.id).context("no such thread")?;
            anyhow::ensure!(
                read.mail_thread(&stop) == thread,
                "the refused start is not in its thread"
            );
            anyhow::ensure!(
                !read
                    .running_starts()
                    .iter()
                    .any(|running| running.thread == thread),
                "the thread is starting again; a reply goes to its agents"
            );
            // A device that has not seen the start run yet may still
            // answer its old stop; the thread's agents take replies.
            let origin = super::origin_prop(thread);
            anyhow::ensure!(
                read.members_under(Some(thread)).is_empty()
                    && !read
                        .agents()
                        .into_iter()
                        .any(|(_, head)| { head.spec.props.get("origin") == Some(&origin) }),
                "the thread's start ran; a reply goes to its agents"
            );
            thread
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
        let held = self.db.read().start_directives(thread).unwrap_or_default();
        let carried = write.held_thread_labels(thread);
        let carried = bound_now(&mut write, &carried);
        let named = bound_now(&mut write, &retry.labels);
        let (directives, labels) = retried(&held, &carried, &retry.directives, &named);
        write.record_start(thread, &directives);
        write.tag(at, thread, labels)?;
        let attempt = RunningStart {
            thread,
            attempt: message,
            host_label: retry.host_label,
        };
        write.begin_start(&attempt);
        write.commit();
        self.spawn_start(attempt);
        Ok(message)
    }

    /// Ends as refused every start a host that stopped left undone: a
    /// restart starts nothing nobody asked for again
    /// (`DECISION-a-restart-does-not-resume-by-itself`), and a reply to the
    /// `failed` stop retries as after any refusal. An agent the start had
    /// made, which never had its words, goes with its workset.
    pub async fn fail_interrupted_starts(self: &Arc<Self>) {
        for start in self.db.read().running_starts() {
            if let Err(error) = self.fail_interrupted(&start).await {
                eprintln!(
                    "rho-agent: ending the interrupted start of #{}: {error:#}",
                    start.thread.0.0
                );
            }
        }
        self.thread_work_changed();
    }

    async fn fail_interrupted(self: &Arc<Self>, start: &RunningStart) -> anyhow::Result<()> {
        let origin = super::origin_prop(start.thread);
        let (made, place) = {
            let read = self.db.read();
            let made: Vec<WorksetId> = read
                .agents()
                .into_iter()
                .filter(|(_, head)| head.spec.props.get("origin") == Some(&origin))
                .map(|(_, head)| head.workset)
                .collect();
            let directives = read.start_directives(start.thread).unwrap_or_default();
            let labels = bound(&read, &read.thread_labels(start.thread));
            let place = match plan(&labels, &directives) {
                Plan::Join(_) => "its swarms".to_owned(),
                Plan::Fresh { place, .. } => place.describe(),
            };
            (made, place)
        };
        for workset in made {
            self.delete_workset(workset).await?;
        }
        let mut write = self.db.write().await;
        self.refuse(
            &mut write,
            start.thread,
            &place,
            &start.host_label,
            INTERRUPTED,
        )?;
        write.complete_start(start.attempt);
        write.commit();
        Ok(())
    }

    /// Runs `attempt` apart from whoever asked for it. Whatever stops it
    /// short is its refusal, so no start is left undone while the host
    /// runs.
    fn spawn_start(self: &Arc<Self>, attempt: RunningStart) {
        // The thread is at work from now until the start is done.
        self.thread_work_changed();
        let pool = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(error) = pool.run_start(&attempt).await {
                pool.refuse_run(&attempt, &error).await;
            }
            pool.thread_work_changed();
        });
    }

    /// Ends `attempt` refused for what stopped it short.
    async fn refuse_run(&self, attempt: &RunningStart, error: &anyhow::Error) {
        let mut write = self.db.write().await;
        let refused = self.refuse(
            &mut write,
            attempt.thread,
            "the thread",
            &attempt.host_label,
            &format!("{error:#}"),
        );
        match refused {
            Ok(()) => {
                write.complete_start(attempt.attempt);
                write.commit();
            }
            Err(also) => eprintln!(
                "rho-agent: start of #{}: {error:#}; and its refusal: {also:#}",
                attempt.thread.0.0
            ),
        }
    }

    /// Starts the work of the attempt's thread by the labels it carries
    /// and its start's directives now, and marks the attempt done.
    async fn run_start(self: &Arc<Self>, attempt: &RunningStart) -> anyhow::Result<()> {
        let RunningStart {
            thread,
            attempt,
            host_label,
        } = attempt;
        let (thread, attempt) = (*thread, *attempt);
        let directives = self.db.read().start_directives(thread).unwrap_or_default();
        let (plan, gone) = {
            let read = self.db.read();
            let labels = bound(&read, &read.thread_labels(thread));
            // A swarm whose agent was deleted cannot take the thread.
            let gone = labels.iter().find_map(|(label, binding)| match binding {
                Some(LabelBinding::Swarm(agent)) if read.agent(*agent).is_none() => {
                    Some(label.clone())
                }
                _ => None,
            });
            (plan(&labels, &directives), gone)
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
        let (place, runtime) = match plan {
            Plan::Join(agents) => {
                let mut write = self.db.write().await;
                let at = UnixMs::now();
                // A swarm reads all the user said in the thread: its
                // opening words, any retry, and what came meanwhile.
                for &agent in &agents {
                    write.join_from(at, thread, thread, agent)?;
                }
                write.complete_start(attempt);
                write.commit();
                for agent in agents {
                    self.wake_agent(thread, agent).await;
                }
                return Ok(());
            }
            Plan::Fresh { place, runtime } => (place, runtime),
        };
        let started = if RuntimeCatalogue::host().choice(&runtime).is_none() {
            Err(anyhow!("the host has no model {runtime}"))
        } else {
            self.start_fresh_agent(thread, &place, &runtime).await
        };
        let agent = match started {
            Ok(agent) => agent,
            Err(error) => {
                let mut write = self.db.write().await;
                let error = format!("{error:#}");
                self.refuse(&mut write, thread, &place.describe(), host_label, &error)?;
                write.complete_start(attempt);
                write.commit();
                return Ok(());
            }
        };
        // The agent joined its thread, with all the user said there, as
        // it was made from the root (`PyRequest::CreateAgent`). A clone of
        // the `:repo` named is there now: its label is kept for next time.
        let mut write = self.db.write().await;
        if let (Workplace::Clone(_), Some(repo)) = (&place, &directives.repo) {
            register_repo(&mut write, UnixMs::now(), thread, repo)?;
        }
        write.complete_start(attempt);
        write.commit();
        if let Err(error) = self.load(agent).await {
            // An agent that cannot run is no start: it goes, so a reply
            // retries, and the thread says why.
            let workset = self.db.read().agent(agent).map(|head| head.workset);
            if let Some(workset) = workset
                && let Err(also) = self.delete_workset(workset).await
            {
                eprintln!("rho-agent: removing workset {workset} of a failed start: {also:#}");
            }
            let mut write = self.db.write().await;
            let error = format!("{error:#}");
            self.refuse(&mut write, thread, &place.describe(), host_label, &error)?;
            write.commit();
        }
        Ok(())
    }

    /// The stop a refused start leaves in its thread
    /// (`agents.a refused start leaves a message`): the place and the host
    /// it could not use, and how its opening words, written again, start it
    /// again.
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
                "failed · did not start · {place} on {}: {}\n\nenter on the opening words to correct :repo, :dir or :model and start again here",
                one_line(host_label),
                one_line(error),
            ),
        )
    }

    /// The agent `thread` starts, in a fresh workset at `place`.
    async fn start_fresh_agent(
        self: &Arc<Self>,
        thread: MessageId,
        place: &Workplace,
        runtime: &RuntimeLabel,
    ) -> anyhow::Result<AgentId> {
        let function = Function::default();
        let (kind, code) = match place {
            Workplace::Clone(repo) => (
                WorksetKind::Isolated,
                snippets::new_agent_on(
                    &function,
                    Utf8Path::new(&clone_source(repo)),
                    "",
                    runtime,
                    Some(thread),
                ),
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
        let (workset, evaluated) = self.create_workset(kind, code).await?;
        if let Some(agent) = evaluated.agent {
            return Ok(agent);
        }
        // A workset whose code made no agent is no one's: it goes.
        if let Err(error) = self.delete_workset(workset).await {
            eprintln!("rho-agent: removing workset {workset} of a failed start: {error:#}");
        }
        Err(anyhow!(
            "{}",
            evaluated
                .error
                .as_deref()
                .map(last_error)
                .unwrap_or("no agent was created")
        ))
    }

    /// Hands a swarm's agent its words in `thread`: stop unloads a
    /// persistent agent rather than deleting it, and delivery brings that
    /// same identity back. One that cannot load leaves a `failed` stop in
    /// the thread, as its work's own failure would.
    async fn wake_agent(self: &Arc<Self>, thread: MessageId, agent: AgentId) {
        if let Err(error) = self.load(agent).await {
            self.post_failed(agent, thread, UnixMs::now(), &format!("{error:#}"))
                .await;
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

/// Why a start a host that stopped left undone was refused.
const INTERRUPTED: &str = "the host restarted before the thread started";

/// Registers the label `:repo` keeps the repository as for next time, on
/// `thread`, whose start cloned it: only a clone that succeeded names a
/// repository worth a label (`SPEC-thread-start`).
fn register_repo(
    write: &mut rho_db::WriteTxn,
    at: UnixMs,
    thread: MessageId,
    repo: &str,
) -> anyhow::Result<()> {
    let held = write.held_labels();
    let Some((label, new)) = repo_label(repo, &held) else {
        return Ok(());
    };
    if new {
        write.set_label(at, &label, Some(LabelBinding::Repo(repo.trim().into())));
    }
    let labels = with(write.held_thread_labels(thread), &[label]);
    write.tag(at, thread, labels)?;
    Ok(())
}

/// Whether `binding` binds the repository `repo` names, however each
/// writes it.
fn binds(binding: &LabelBinding, repo: &str) -> bool {
    matches!(binding, LabelBinding::Repo(bound) if repository(bound) == repository(repo))
}

/// Which repository `repo` names, the same however it is written: over
/// ssh, scp-like or https, with or without a user, a port, `.git` or a
/// trailing slash, in any case, `git@github.com:Org/tide.git` and
/// `https://github.com/org/tide` are `github.com/org/tide`. A path on the
/// host is its own, `~` the host's home.
fn repository(repo: &str) -> String {
    let repo = repo.trim().trim_end_matches('/');
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let (authority, path) = match repo.split_once("://") {
        Some(("file", path)) => return clone_source(path),
        Some((_, rest)) => rest.split_once('/').unwrap_or((rest, "")),
        None => match repo.split_once(':') {
            Some((authority, path)) if !authority.contains('/') => (authority, path),
            _ => return clone_source(repo),
        },
    };
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    format!("{host}/{}", path.trim_matches('/')).to_ascii_lowercase()
}

/// What the workset clones for `:repo <repo>`: a path on the host with
/// `~` for its home, as the user wrote it, made the host's; a URL as is.
fn clone_source(repo: &str) -> String {
    let repo = repo.trim();
    match repo.starts_with('~') {
        true => host_path(repo).map_or_else(|_| repo.to_owned(), String::from),
        false => repo.to_owned(),
    }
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

    /// One repository however it is written registers one label: over
    /// https or ssh, with `.git` or without, in another case.
    #[test]
    fn a_repository_written_another_way_is_the_same_one() {
        let held = [(label("tide"), repo("git@github.com:Org/tide.git"))];
        for other in [
            "https://github.com/org/tide",
            "https://github.com/org/tide.git/",
            "ssh://git@github.com:22/org/tide.git",
            "git@github.com:org/tide",
        ] {
            assert_eq!(
                repo_label(other, &held),
                Some((label("tide"), false)),
                "{other}"
            );
        }
        assert_eq!(
            repo_label("https://gitlab.com/org/tide", &held),
            Some((label("org/tide"), true)),
            "another forge's tide is another repository"
        );
        let home = dirs::home_dir().unwrap();
        let held = [(
            label("notes"),
            repo(&format!("{}/src/notes", home.display())),
        )];
        assert_eq!(
            repo_label("~/src/notes", &held),
            Some((label("notes"), false))
        );
        assert_eq!(
            clone_source("~/src/notes"),
            format!("{}/src/notes", home.display())
        );
        assert_eq!(
            clone_source(" git@github.com:org/tide.git"),
            "git@github.com:org/tide.git"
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
    /// A retry that names a workspace, as a label or a directive, works
    /// there in place of the start's workspace, label or directive; its
    /// `:model` and other labels add to the start's.
    #[test]
    fn a_retry_names_the_workspace_it_works_in() {
        let tide = ("tide", Some(repo("git@github.com:org/tide.git")));
        let src = ("src", Some(LabelBinding::Dir("~/src".into())));
        let flaky = ("flaky", Some(LabelBinding::Tag));
        let named = |labels: &[(&str, Option<LabelBinding>)]| -> Vec<_> {
            labels
                .iter()
                .map(|(name, binding)| (label(name), binding.clone()))
                .collect()
        };
        let names =
            |labels: &[&str]| -> Vec<LabelName> { labels.iter().map(|n| label(n)).collect() };
        let wrong = Directives {
            repo: Some("git@github.com:org/tdie.git".into()),
            model: Some(RuntimeLabel::parse("sol-high").unwrap()),
            ..Directives::default()
        };
        // The start's `:repo` was wrong; the retry names the label.
        let (directives, labels) = retried(
            &wrong,
            &named(&[flaky.clone()]),
            &Directives::default(),
            &named(&[tide.clone()]),
        );
        assert_eq!(
            directives,
            Directives {
                model: wrong.model.clone(),
                ..Directives::default()
            }
        );
        assert_eq!(labels, names(&["flaky", "tide"]));
        let labels_only = named(&[src.clone(), flaky.clone()]);
        // The start's workspace label was wrong; the retry names another.
        let (directives, labels) = retried(
            &Directives::default(),
            &labels_only,
            &Directives::default(),
            &named(&[tide.clone()]),
        );
        assert_eq!(labels, names(&["flaky", "tide"]));
        assert_eq!(
            plan_of(&named(&[flaky.clone(), tide.clone()]), &directives),
            Workplace::Clone("git@github.com:org/tide.git".into())
        );
        // A `:dir` replaces the workspace label; a tag adds to it.
        let at = Directives {
            dir: Some("/tmp/x".into()),
            ..Directives::default()
        };
        let (directives, labels) = retried(&wrong, &labels_only, &at, &named(&[("urgent", None)]));
        assert_eq!(labels, names(&["flaky", "urgent"]));
        assert_eq!(
            (directives.repo, directives.dir, directives.model),
            (None, Some("/tmp/x".into()), wrong.model.clone())
        );
        // A `:model` alone keeps the workspace.
        let model = Directives {
            model: Some(RuntimeLabel::parse("opus-high").unwrap()),
            ..Directives::default()
        };
        let (directives, labels) = retried(&wrong, &labels_only, &model, &[]);
        assert_eq!(labels, names(&["src", "flaky"]));
        assert_eq!(directives.repo, wrong.repo);
    }

    fn plan_of(labels: &[(LabelName, Option<LabelBinding>)], directives: &Directives) -> Workplace {
        match plan(labels, directives) {
            Plan::Fresh { place, .. } => place,
            Plan::Join(_) => panic!("no swarm here"),
        }
    }

    /// A start logged and not done outlasts the host, to be refused; done,
    /// it is no longer running and a resend finds it done.
    #[tokio::test]
    async fn an_undone_start_outlasts_the_host() {
        use crate::store::StoreWrite as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let message = |n| MessageId(rho_agent_types::ChatSeq(n));
        let (root, retry) = (message(3), message(9));
        {
            let db = rho_db::RhoDb::open(&path);
            let mut write = db.write().await;
            write.init_store_tables();
            for attempt in [root, retry] {
                write.begin_start(&RunningStart {
                    thread: root,
                    attempt,
                    host_label: "lab".into(),
                });
            }
            write.complete_start(root);
            write.commit();
        }
        let db = rho_db::RhoDb::open(&path);
        assert_eq!(
            db.read().running_starts(),
            [RunningStart {
                thread: root,
                attempt: retry,
                host_label: "lab".into(),
            }]
        );
        assert!(db.read().start_done(root) && !db.read().start_done(retry));
        let mut write = db.write().await;
        write.complete_start(retry);
        write.commit();
        assert!(db.read().running_starts().is_empty());
        assert!(db.read().start_done(retry));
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
