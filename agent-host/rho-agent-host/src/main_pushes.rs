//! Main pushes on the host's side (`specs/SPEC-main-push-leases.md`,
//! `product/agents.md` `rule a main push needs a lease`): the leases the user
//! grants from a window, and the gate Octo asks before every git request and
//! pull request merge.
//!
//! A lease names one workset and one repository and ends at an absolute
//! time; it lives in the host's database, so it outlasts a restart, and
//! only a window grants one ([`crate::host`] refuses a grant from this
//! machine, where the agents' own tools connect). Fetches and pushes of
//! other branches pass freely. A protected-ref mutation without a lease is
//! refused at once, in words the agent reads, and the refusal is recorded
//! for the thread's title row until a lease comes. What the host heard
//! goes to every window on its [`MainPushes`] stream; that, and the
//! repositories each workset reached, are kept only while the host runs.

use std::collections::BTreeMap;
use std::sync::Mutex;

use octo_server::GitAccess;
use rho_agent_hosts::protocol::{MAIN_PUSH_REFUSED, MainPushes as Heard, Repo, WorksetRepo};
use rho_agent_types::{UnixMs, WorksetId};
use rho_db::RhoDb;

/// Each lease's end, in milliseconds since the Unix epoch, by
/// `<workset> <repo>`.
const LEASES_TABLE: &str = "rho_agent_host_main_push_leases_v1";
const LEASES: redb::TableDefinition<&str, u64> = redb::TableDefinition::new(LEASES_TABLE);

pub(crate) struct MainPushes {
    db: RhoDb,
    /// Each repository a workset's git reached since the host started, and
    /// when it was last refused for want of a lease, if it was since one
    /// was last granted.
    reached: Mutex<BTreeMap<(WorksetId, Repo), Option<UnixMs>>>,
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
            reached: Mutex::default(),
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

    /// Grants `workset` main pushes on `repo` until `until`, in place of
    /// any lease it had there. Ended leases go from the database.
    pub(crate) async fn allow(&self, workset: WorksetId, repo: Repo, until: UnixMs) {
        let now = UnixMs::now();
        let mut write = self.db.write().await;
        let mut table = write.open_table(LEASES);
        let ended: Vec<String> = table
            .iter()
            .filter(|(_, until)| UnixMs(until.value()) <= now)
            .map(|(key, _)| key.value().to_owned())
            .collect();
        for key in ended {
            table.remove(key.as_str());
        }
        table.insert(key(workset, &repo).as_str(), until.0);
        drop(table);
        write.commit();
        // The refusal is answered.
        self.reached.lock().unwrap().insert((workset, repo), None);
        self.changed.send_replace(());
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

    /// The gate's word on `access` to `repo` by an agent of `workset`
    /// (`None`: by no agent this host knows), at `now`. Records that the
    /// workset reached the repository, and a refusal when there is one.
    pub(crate) fn admit(
        &self,
        workset: Option<WorksetId>,
        repo: &Repo,
        access: GitAccess,
        now: UnixMs,
    ) -> Result<(), String> {
        let Some(workset) = workset else {
            return match access {
                GitAccess::Reach => Ok(()),
                GitAccess::Protected => Err(format!(
                    "{MAIN_PUSH_REFUSED}, which only an agent's workset can hold: \
                     run this in an agent's shell"
                )),
            };
        };
        let pair = (workset, repo.clone());
        let leased = access == GitAccess::Reach || self.leases(now).contains_key(&pair);
        let mut reached = self.reached.lock().unwrap();
        let known = reached.contains_key(&pair);
        if leased {
            reached.entry(pair).or_insert(None);
            drop(reached);
            if !known {
                self.changed.send_replace(());
            }
            return Ok(());
        }
        reached.insert(pair, Some(now));
        drop(reached);
        self.changed.send_replace(());
        Err(format!(
            "{MAIN_PUSH_REFUSED}: ask the user in your thread to run `allow main pushes` \
             for {repo}"
        ))
    }

    /// What a window hears, at `now`.
    pub(crate) fn heard(&self, now: UnixMs) -> Heard {
        let mut repos: BTreeMap<(WorksetId, Repo), WorksetRepo> = self
            .reached
            .lock()
            .unwrap()
            .iter()
            .map(|((workset, repo), refused_at)| {
                let entry = WorksetRepo {
                    workset: *workset,
                    repo: repo.clone(),
                    lease_until: None,
                    refused_at: *refused_at,
                };
                ((*workset, repo.clone()), entry)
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
}

#[cfg(test)]
mod tests {
    use octo_server::GitAccess;
    use rho_agent_hosts::protocol::{MAIN_PUSH_REFUSED, Repo, WorksetRepo};
    use rho_agent_types::{UnixMs, WorksetId};

    use super::MainPushes;

    fn workset(text: &str) -> WorksetId {
        text.parse().unwrap()
    }

    fn repo(text: &str) -> Repo {
        Repo::parse(text).unwrap()
    }

    const HOUR: u64 = 3_600_000;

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
        let mine = workset("0a1b2c3d4e5f");
        assert_eq!(
            pushes.admit(Some(mine), &repo("acme/rho"), GitAccess::Reach, now),
            Ok(())
        );
        assert_eq!(
            pushes.heard(now).repos,
            [WorksetRepo {
                workset: mine,
                repo: repo("acme/rho"),
                lease_until: None,
                refused_at: None,
            }]
        );
        let reason =
            refused(pushes.admit(Some(mine), &repo("acme/rho"), GitAccess::Protected, now));
        assert!(reason.contains("acme/rho"), "{reason}");
        assert_eq!(pushes.heard(now).repos[0].refused_at, Some(now));
    }

    /// A lease covers its own workset and repository and nothing else: not
    /// the same workset's other repository, nor another workset.
    #[tokio::test]
    async fn a_lease_covers_one_workset_and_one_repo() {
        let pushes = pushes();
        let now = UnixMs::now();
        let (mine, theirs) = (workset("0a1b2c3d4e5f"), workset("ffffffffffff"));
        pushes
            .allow(mine, repo("acme/rho"), UnixMs(now.0 + HOUR))
            .await;
        assert_eq!(
            pushes.admit(Some(mine), &repo("Acme/Rho"), GitAccess::Protected, now),
            Ok(())
        );
        refused(pushes.admit(Some(mine), &repo("acme/other"), GitAccess::Protected, now));
        refused(pushes.admit(Some(theirs), &repo("acme/rho"), GitAccess::Protected, now));
        refused(pushes.admit(None, &repo("acme/rho"), GitAccess::Protected, now));
    }

    /// A lease ends at its time, on the host's clock, and a later grant
    /// replaces it, shorter too; one that has ended is gone from what
    /// windows hear.
    #[tokio::test]
    async fn a_lease_ends_at_its_time() {
        let pushes = pushes();
        let now = UnixMs::now();
        let mine = workset("0a1b2c3d4e5f");
        pushes
            .allow(mine, repo("acme/rho"), UnixMs(now.0 + HOUR))
            .await;
        refused(pushes.admit(
            Some(mine),
            &repo("acme/rho"),
            GitAccess::Protected,
            UnixMs(now.0 + HOUR),
        ));
        pushes
            .allow(mine, repo("acme/rho"), UnixMs(now.0 + 1))
            .await;
        refused(pushes.admit(
            Some(mine),
            &repo("acme/rho"),
            GitAccess::Protected,
            UnixMs(now.0 + 2),
        ));
        let heard = pushes.heard(UnixMs(now.0 + 2)).repos;
        assert_eq!(heard[0].lease_until, None);
        assert_eq!(heard[0].refused_at, Some(UnixMs(now.0 + 2)));
    }

    /// Granting answers the refusal; revoking ends the lease at once and
    /// says whether one held.
    #[tokio::test]
    async fn a_grant_answers_the_refusal_and_a_revoke_ends_the_lease() {
        let pushes = pushes();
        let now = UnixMs::now();
        let mine = workset("0a1b2c3d4e5f");
        refused(pushes.admit(Some(mine), &repo("acme/rho"), GitAccess::Protected, now));
        let mut changed = pushes.subscribe();
        changed.mark_unchanged();
        pushes
            .allow(mine, repo("acme/rho"), UnixMs(now.0 + HOUR))
            .await;
        assert!(changed.has_changed().unwrap());
        let heard = pushes.heard(now).repos;
        assert_eq!(heard[0].refused_at, None);
        assert_eq!(heard[0].lease_until, Some(UnixMs(now.0 + HOUR)));
        assert!(pushes.revoke(mine, &repo("acme/rho")).await);
        refused(pushes.admit(Some(mine), &repo("acme/rho"), GitAccess::Protected, now));
        assert!(!pushes.revoke(mine, &repo("acme/rho")).await, "none held");
    }

    /// A lease outlasts the host: it is in the database, and a host that
    /// opens it again enforces it.
    #[tokio::test]
    async fn a_lease_outlasts_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rho.redb");
        let now = UnixMs::now();
        let mine = workset("0a1b2c3d4e5f");
        {
            let pushes = MainPushes::new(rho_db::RhoDb::open(&path));
            pushes
                .allow(mine, repo("acme/rho"), UnixMs(now.0 + HOUR))
                .await;
        }
        let pushes = MainPushes::new(rho_db::RhoDb::open(&path));
        assert_eq!(
            pushes.admit(Some(mine), &repo("acme/rho"), GitAccess::Protected, now),
            Ok(())
        );
    }
}
