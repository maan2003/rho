//! Main pushes on the host's side (`specs/SPEC-main-push-leases.md`,
//! `product/agents.md` `rule a main push needs a lease`): the leases the user
//! grants from a window, and the gate Octo asks before every git request and
//! pull request merge.
//!
//! A lease names one workset and one repository and ends at an absolute
//! time. Only a window grants one ([`crate::host`] refuses a grant from a
//! client of this machine the user has not paired, as agents' own tools
//! are). Fetches and pushes of other branches pass freely. A
//! protected-ref mutation without a lease is refused at once, in words the
//! agent reads, and the refusal is recorded for the thread's title row
//! until a lease comes or [`REFUSAL_LIFETIME`] passes. The leases, the
//! repositories each workset reached and the refusals live in the host's
//! database, so they outlast a restart; what the host heard goes to every
//! window on its [`MainPushes`] stream.

use std::collections::BTreeMap;

use octo_server::GitAccess;
use rho_agent_hosts::protocol::{MAIN_PUSH_REFUSED, MainPushes as Heard, Repo, WorksetRepo};
use rho_agent_types::{AgentId, UnixMs, WorksetId};
use rho_db::RhoDb;

/// Each lease's end, in milliseconds since the Unix epoch, by
/// `<workset> <repo>`.
const LEASES_TABLE: &str = "rho_agent_host_main_push_leases_v1";
const LEASES: redb::TableDefinition<&str, u64> = redb::TableDefinition::new(LEASES_TABLE);

/// Each repository a workset's git reached, by `<workset> <repo>`, with
/// the refusal that waits for a lease there, if one does: when, in
/// milliseconds since the Unix epoch, and the agent refused.
const REACHED_TABLE: &str = "rho_agent_host_main_push_reached_v1";
const REACHED: redb::TableDefinition<&str, Option<(u64, AgentId)>> =
    redb::TableDefinition::new(REACHED_TABLE);

/// How long a refusal marks its thread and stands for the agent that waits
/// on it. Past that no one waits, and a grant must be picked by name.
pub(crate) const REFUSAL_LIFETIME: u64 = 24 * 60 * 60 * 1000;

/// The agent behind a git request, and its workset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pusher {
    pub(crate) agent: AgentId,
    pub(crate) workset: WorksetId,
}

/// A refused protected-ref mutation no lease has answered yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) at: UnixMs,
    pub(crate) agent: AgentId,
}

impl Refusal {
    fn stands(&self, now: UnixMs) -> bool {
        now.0 < self.at.0.saturating_add(REFUSAL_LIFETIME)
    }
}

pub(crate) struct MainPushes {
    db: RhoDb,
    changed: tokio::sync::watch::Sender<()>,
}

fn key(workset: WorksetId, repo: &Repo) -> String {
    format!("{workset} {repo}")
}

fn parse_key(key: &str) -> Option<(WorksetId, Repo)> {
    let (workset, repo) = key.split_once(' ')?;
    Some((workset.parse().ok()?, Repo::parse(repo).ok()?))
}

impl MainPushes {
    pub(crate) fn new(db: RhoDb) -> Self {
        Self {
            db,
            changed: tokio::sync::watch::channel(()).0,
        }
    }

    /// Hears each change to what [`Self::heard`] says.
    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// The leases that have not ended by `now`.
    fn leases(&self, now: UnixMs) -> BTreeMap<(WorksetId, Repo), UnixMs> {
        let read = self.db.read();
        if !read.has_table(LEASES_TABLE) {
            return BTreeMap::new();
        }
        read.open_table(LEASES)
            .iter()
            .filter_map(|(key, until)| {
                let until = UnixMs(until.value());
                (until > now).then(|| Some((parse_key(key.value())?, until)))?
            })
            .collect()
    }

    /// Every repository a workset reached, with its refusal, standing or
    /// not.
    fn reached(&self) -> BTreeMap<(WorksetId, Repo), Option<Refusal>> {
        let read = self.db.read();
        if !read.has_table(REACHED_TABLE) {
            return BTreeMap::new();
        }
        read.open_table(REACHED)
            .iter()
            .filter_map(|(key, refusal)| {
                let refusal = refusal.value().map(|(at, agent)| Refusal {
                    at: UnixMs(at),
                    agent,
                });
                Some((parse_key(key.value())?, refusal))
            })
            .collect()
    }

    /// Records `refusal` for `workset`'s reach of `repo` (`None`: reached,
    /// and nothing waits).
    async fn record(&self, workset: WorksetId, repo: &Repo, refusal: Option<Refusal>) {
        let mut write = self.db.write().await;
        let mut table = write.open_table(REACHED);
        table.insert(
            key(workset, repo).as_str(),
            refusal.map(|refusal| (refusal.at.0, refusal.agent)),
        );
        drop(table);
        write.commit();
        self.changed.send_replace(());
    }

    /// The agent a refusal of `workset` on `repo` left waiting at `now`,
    /// if one does.
    pub(crate) fn refused(&self, workset: WorksetId, repo: &Repo, now: UnixMs) -> Option<AgentId> {
        self.reached()
            .remove(&(workset, repo.clone()))
            .flatten()
            .filter(|refusal| refusal.stands(now))
            .map(|refusal| refusal.agent)
    }

    /// Grants `workset` main pushes on `repo` until `until`, in place of
    /// any lease it had there. Ended leases go from the database. Answers
    /// with the refusal the grant answers, if one stood at `now`: its agent
    /// waits for word of it.
    pub(crate) async fn allow(
        &self,
        workset: WorksetId,
        repo: Repo,
        until: UnixMs,
        now: UnixMs,
    ) -> Option<Refusal> {
        let pair_key = key(workset, &repo);
        let mut write = self.db.write().await;
        let mut leases = write.open_table(LEASES);
        let ended: Vec<String> = leases
            .iter()
            .filter(|(_, until)| UnixMs(until.value()) <= now)
            .map(|(key, _)| key.value().to_owned())
            .collect();
        for key in ended {
            leases.remove(key.as_str());
        }
        leases.insert(pair_key.as_str(), until.0);
        drop(leases);
        let mut reached = write.open_table(REACHED);
        let answered = reached
            .get(pair_key.as_str())
            .and_then(|row| row.value())
            .map(|(at, agent)| Refusal {
                at: UnixMs(at),
                agent,
            })
            .filter(|refusal| refusal.stands(now));
        reached.insert(pair_key.as_str(), None);
        drop(reached);
        write.commit();
        self.changed.send_replace(());
        answered
    }

    /// Ends `workset`'s lease on `repo` now. Says whether one held.
    pub(crate) async fn revoke(&self, workset: WorksetId, repo: &Repo) -> bool {
        let held = self
            .leases(UnixMs::now())
            .contains_key(&(workset, repo.clone()));
        let mut write = self.db.write().await;
        let mut table = write.open_table(LEASES);
        table.remove(key(workset, repo).as_str());
        drop(table);
        write.commit();
        self.changed.send_replace(());
        held
    }

    /// The gate's word on `access` to `repo` by `pusher` (`None`: by no
    /// agent this host knows), at `now`. Records that the workset reached
    /// the repository, and a refusal when there is one.
    pub(crate) async fn admit(
        &self,
        pusher: Option<Pusher>,
        repo: &Repo,
        access: GitAccess,
        now: UnixMs,
    ) -> Result<(), String> {
        let Some(Pusher { agent, workset }) = pusher else {
            return match access {
                GitAccess::Reach => Ok(()),
                GitAccess::Protected => Err(format!(
                    "{MAIN_PUSH_REFUSED}, which only an agent's workset can hold: \
                     run this in an agent's shell or notebook"
                )),
            };
        };
        let pair = (workset, repo.clone());
        let leased = access == GitAccess::Reach || self.leases(now).contains_key(&pair);
        if leased {
            if !self.reached().contains_key(&pair) {
                self.record(workset, repo, None).await;
            }
            return Ok(());
        }
        self.record(workset, repo, Some(Refusal { at: now, agent }))
            .await;
        Err(format!(
            "{MAIN_PUSH_REFUSED}: ask the user in your thread to run `allow main pushes` \
             for {repo}"
        ))
    }

    /// What a window hears, at `now`.
    pub(crate) fn heard(&self, now: UnixMs) -> Heard {
        let mut repos: BTreeMap<(WorksetId, Repo), WorksetRepo> = self
            .reached()
            .into_iter()
            .map(|((workset, repo), refusal)| {
                let entry = WorksetRepo {
                    workset,
                    repo: repo.clone(),
                    lease_until: None,
                    refused_at: refusal
                        .filter(|refusal| refusal.stands(now))
                        .map(|refusal| refusal.at),
                };
                ((workset, repo), entry)
            })
            .collect();
        for ((workset, repo), until) in self.leases(now) {
            repos
                .entry((workset, repo.clone()))
                .or_insert(WorksetRepo {
                    workset,
                    repo,
                    lease_until: None,
                    refused_at: None,
                })
                .lease_until = Some(until);
        }
        Heard {
            repos: repos.into_values().collect(),
        }
    }

    /// When what [`Self::heard`] says next changes by time alone, after
    /// `now`: the first standing refusal lapses.
    pub(crate) fn next_lapse(&self, now: UnixMs) -> Option<UnixMs> {
        self.reached()
            .into_values()
            .flatten()
            .filter(|refusal| refusal.stands(now))
            .map(|refusal| UnixMs(refusal.at.0 + REFUSAL_LIFETIME))
            .min()
    }
}

#[cfg(test)]
mod tests {
    use octo_server::GitAccess;
    use rho_agent_hosts::protocol::{MAIN_PUSH_REFUSED, Repo, WorksetRepo};
    use rho_agent_types::{AgentId, AgentIdDomain, UnixMs, WorksetId};

    use super::{MainPushes, Pusher, REFUSAL_LIFETIME, Refusal};

    fn workset(text: &str) -> WorksetId {
        text.parse().unwrap()
    }

    fn agent(n: u64) -> AgentId {
        AgentId::from_counter(n, &AgentIdDomain(7)).unwrap()
    }

    fn pusher(n: u64, text: &str) -> Option<Pusher> {
        Some(Pusher {
            agent: agent(n),
            workset: workset(text),
        })
    }

    fn repo(text: &str) -> Repo {
        Repo::parse(text).unwrap()
    }

    const HOUR: u64 = 3_600_000;
    const MINE: &str = "0a1b2c3d4e5f";

    fn pushes() -> MainPushes {
        MainPushes::new(rho_db::RhoDb::in_memory())
    }

    fn refused(result: Result<(), String>) -> String {
        let reason = result.expect_err("refused");
        assert!(reason.starts_with(MAIN_PUSH_REFUSED), "{reason}");
        reason
    }

    /// Unleased, a protected mutation is refused with the reason, and the
    /// refusal is what windows hear; reading the repository is not.
    #[tokio::test]
    async fn a_main_push_without_a_lease_is_refused_and_recorded() {
        let pushes = pushes();
        let now = UnixMs::now();
        let mine = pusher(1, MINE);
        assert_eq!(
            pushes
                .admit(mine, &repo("acme/rho"), GitAccess::Reach, now)
                .await,
            Ok(())
        );
        assert_eq!(
            pushes.heard(now).repos,
            [WorksetRepo {
                workset: workset(MINE),
                repo: repo("acme/rho"),
                lease_until: None,
                refused_at: None,
            }]
        );
        let reason = refused(
            pushes
                .admit(mine, &repo("acme/rho"), GitAccess::Protected, now)
                .await,
        );
        assert!(reason.contains("acme/rho"), "{reason}");
        assert_eq!(pushes.heard(now).repos[0].refused_at, Some(now));
    }

    /// A lease covers its own workset and repository and nothing else: not
    /// the same workset's other repository, nor another workset.
    #[tokio::test]
    async fn a_lease_covers_one_workset_and_one_repo() {
        let pushes = pushes();
        let now = UnixMs::now();
        pushes
            .allow(workset(MINE), repo("acme/rho"), UnixMs(now.0 + HOUR), now)
            .await;
        assert_eq!(
            pushes
                .admit(
                    pusher(1, MINE),
                    &repo("Acme/Rho"),
                    GitAccess::Protected,
                    now
                )
                .await,
            Ok(())
        );
        for (who, name) in [
            (pusher(1, MINE), "acme/other"),
            (pusher(2, "ffffffffffff"), "acme/rho"),
            (None, "acme/rho"),
        ] {
            refused(
                pushes
                    .admit(who, &repo(name), GitAccess::Protected, now)
                    .await,
            );
        }
    }

    /// A lease ends at its time, on the host's clock, and a later grant
    /// replaces it, shorter too; one that has ended is gone from what
    /// windows hear.
    #[tokio::test]
    async fn a_lease_ends_at_its_time() {
        let pushes = pushes();
        let now = UnixMs::now();
        let mine = pusher(1, MINE);
        pushes
            .allow(workset(MINE), repo("acme/rho"), UnixMs(now.0 + HOUR), now)
            .await;
        let later = UnixMs(now.0 + HOUR);
        refused(
            pushes
                .admit(mine, &repo("acme/rho"), GitAccess::Protected, later)
                .await,
        );
        pushes
            .allow(workset(MINE), repo("acme/rho"), UnixMs(now.0 + 1), now)
            .await;
        let after = UnixMs(now.0 + 2);
        refused(
            pushes
                .admit(mine, &repo("acme/rho"), GitAccess::Protected, after)
                .await,
        );
        let heard = pushes.heard(after).repos;
        assert_eq!(heard[0].lease_until, None);
        assert_eq!(heard[0].refused_at, Some(after));
    }

    /// Granting answers the refusal, and names the agent refused, so word
    /// reaches the one that waits; revoking ends the lease at once and
    /// says whether one held.
    #[tokio::test]
    async fn a_grant_answers_the_refusal_and_a_revoke_ends_the_lease() {
        let pushes = pushes();
        let now = UnixMs::now();
        refused(
            pushes
                .admit(
                    pusher(1, MINE),
                    &repo("acme/rho"),
                    GitAccess::Protected,
                    now,
                )
                .await,
        );
        // Another agent of the workset is refused later: it waits now.
        let later = UnixMs(now.0 + 5);
        refused(
            pushes
                .admit(
                    pusher(2, MINE),
                    &repo("acme/rho"),
                    GitAccess::Protected,
                    later,
                )
                .await,
        );
        let mut changed = pushes.subscribe();
        changed.mark_unchanged();
        let answered = pushes
            .allow(workset(MINE), repo("acme/rho"), UnixMs(now.0 + HOUR), later)
            .await;
        assert_eq!(
            answered,
            Some(Refusal {
                at: later,
                agent: agent(2)
            })
        );
        assert!(changed.has_changed().unwrap());
        let heard = pushes.heard(later).repos;
        assert_eq!(heard[0].refused_at, None);
        assert_eq!(heard[0].lease_until, Some(UnixMs(now.0 + HOUR)));
        // A second grant answers nothing: no one waits.
        let again = pushes
            .allow(workset(MINE), repo("acme/rho"), UnixMs(now.0 + HOUR), later)
            .await;
        assert_eq!(again, None);
        assert!(pushes.revoke(workset(MINE), &repo("acme/rho")).await);
        refused(
            pushes
                .admit(
                    pusher(1, MINE),
                    &repo("acme/rho"),
                    GitAccess::Protected,
                    later,
                )
                .await,
        );
        assert!(
            !pushes.revoke(workset(MINE), &repo("acme/rho")).await,
            "none held"
        );
    }

    /// A refusal lapses after a day: windows stop hearing it, a grant
    /// answers no one, and the stream knows when to say so.
    #[tokio::test]
    async fn a_refusal_lapses() {
        let pushes = pushes();
        let now = UnixMs(1_000_000);
        refused(
            pushes
                .admit(
                    pusher(1, MINE),
                    &repo("acme/rho"),
                    GitAccess::Protected,
                    now,
                )
                .await,
        );
        let lapse = UnixMs(now.0 + REFUSAL_LIFETIME);
        assert_eq!(pushes.next_lapse(now), Some(lapse));
        let before = UnixMs(lapse.0 - 1);
        assert_eq!(pushes.heard(before).repos[0].refused_at, Some(now));
        assert_eq!(pushes.heard(lapse).repos[0].refused_at, None);
        assert_eq!(pushes.next_lapse(lapse), None);
        let answered = pushes
            .allow(
                workset(MINE),
                repo("acme/rho"),
                UnixMs(lapse.0 + HOUR),
                lapse,
            )
            .await;
        assert_eq!(answered, None);
    }

    /// Leases, reached repositories and standing refusals outlast the
    /// host: they are in the database, and a host that opens it again
    /// enforces and reports them.
    #[tokio::test]
    async fn what_the_host_heard_outlasts_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rho.redb");
        let now = UnixMs::now();
        {
            let pushes = MainPushes::new(rho_db::RhoDb::open(&path));
            pushes
                .allow(workset(MINE), repo("acme/rho"), UnixMs(now.0 + HOUR), now)
                .await;
            refused(
                pushes
                    .admit(
                        pusher(1, MINE),
                        &repo("acme/docs"),
                        GitAccess::Protected,
                        now,
                    )
                    .await,
            );
            pushes
                .admit(pusher(1, MINE), &repo("acme/site"), GitAccess::Reach, now)
                .await
                .unwrap();
        }
        let pushes = MainPushes::new(rho_db::RhoDb::open(&path));
        assert_eq!(
            pushes
                .admit(
                    pusher(1, MINE),
                    &repo("acme/rho"),
                    GitAccess::Protected,
                    now
                )
                .await,
            Ok(())
        );
        let heard = pushes.heard(now).repos;
        let names: Vec<(&str, Option<UnixMs>)> = heard
            .iter()
            .map(|entry| (entry.repo.as_str(), entry.refused_at))
            .collect();
        assert_eq!(
            names,
            [
                ("acme/docs", Some(now)),
                ("acme/rho", None),
                ("acme/site", None)
            ]
        );
        let answered = pushes
            .allow(workset(MINE), repo("acme/docs"), UnixMs(now.0 + HOUR), now)
            .await;
        assert_eq!(answered.map(|refusal| refusal.agent), Some(agent(1)));
    }
}
