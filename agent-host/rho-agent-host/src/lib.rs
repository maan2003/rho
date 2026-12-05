#![recursion_limit = "256"]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use rho_agent::db::AgentReadTxnExt as _;
use rho_agent::host::pool::AgentPool;
use rho_agent::store::StoreRead as _;
use rho_agent_types::AgentId;
use rho_agents_client::protocol::AuthState;
use rho_db::RhoDb;
use rho_inference::Accounts;
use rho_rpc::protocol::{Open, Opened, Protocol, read_frame, write_frame};
use tokio::sync::Mutex as TokioMutex;

mod agent_images;
mod agents;
pub mod debug;
mod desktop;
mod gccp;
mod host;
mod mail;
mod main_pushes;
// Not served: see `Protocol::Voice` in `serve_stream`.
#[allow(dead_code)]
mod realtime;
mod secret_store;
mod transcript;
mod usage;

/// FDNAME under which messaging-platform secrets live in the systemd fd store.
const PLATFORM_SECRETS_FD_STORE_NAME: &str = "platform-secrets";
pub fn default_db_path() -> anyhow::Result<PathBuf> {
    let base = dirs::state_dir().ok_or_else(|| anyhow::anyhow!("state directory not available"))?;
    Ok(base.join("rho").join("rho.redb"))
}

/// Run the cache of flake dev shells, shared by every workset process and
/// every `nix develop` in a view over the shared cache directory, as a child
/// that dies with the host and is started again if it exits; without it,
/// shells are evaluated uncached. Only the host runs it, not every
/// `AgentPool`, and it gets no stdin or stdout: a daemon outliving a test
/// would otherwise hold the test's output open.
fn run_devshell_daemon(worksets: &rho_fs_view::Worksets) {
    let program = rho_fs_view::devshell_daemon();
    // A host over another root than the default tells the daemon where.
    let dir = worksets.devshell_cache_dir().into_std_path_buf();
    let other = rho_fs_view::devshell_dir().ok() != Some(dir.clone());
    tokio::spawn(async move {
        loop {
            let mut command = tokio::process::Command::new(&program);
            if other {
                command.env("RHO_DEVSHELL_DIR", &dir);
            }
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .kill_on_drop(true);
            unsafe {
                command.pre_exec(|| {
                    rustix::process::set_parent_process_death_signal(Some(
                        rustix::process::Signal::TERM,
                    ))?;
                    Ok(())
                });
            }
            let status = match command.spawn() {
                Ok(mut child) => child.wait().await,
                Err(error) => {
                    eprintln!(
                        "dev shell cache unavailable: {} failed: {error}",
                        program.display()
                    );
                    return;
                }
            };
            eprintln!("dev shell cache daemon exited ({status:?}), restarting");
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    });
}

#[cfg(unix)]
fn login_environment() -> anyhow::Result<Vec<(OsString, OsString)>> {
    use std::os::unix::ffi::OsStringExt as _;

    let home = dirs::home_dir().context("home directory not available")?;
    let mut command = std::process::Command::new("bash");
    command
        .args(["-lc", "exec env -0"])
        .env_clear()
        .env("HOME", &home)
        .current_dir(&home);
    for name in ["PATH", "USER", "LOGNAME", "SHELL", "XDG_RUNTIME_DIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let output = command
        .output()
        .context("capture login-shell environment")?;
    anyhow::ensure!(
        output.status.success(),
        "login shell failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );

    let mut environment = Vec::new();
    for entry in output.stdout.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        let Some(separator) = entry.iter().position(|byte| *byte == b'=') else {
            anyhow::bail!("login shell emitted malformed environment output");
        };
        let name = &entry[..separator];
        if matches!(name, b"PWD" | b"OLDPWD" | b"SHLVL" | b"_") || name.starts_with(b"DIRENV_") {
            continue;
        }
        environment.push((
            OsString::from_vec(name.to_vec()),
            OsString::from_vec(entry[separator + 1..].to_vec()),
        ));
    }
    Ok(environment)
}

fn strip_github_environment(environment: &mut Vec<(OsString, OsString)>) {
    environment.retain(|(name, _)| {
        !matches!(
            name.to_str(),
            Some("GH_TOKEN" | "GITHUB_TOKEN" | "GH_HOST" | "GH_CONFIG_DIR")
        )
    });
}

fn configure_octo_git_transport(environment: &mut Vec<(OsString, OsString)>) -> anyhow::Result<()> {
    let count = environment
        .iter()
        .find_map(|(name, value)| (name == "GIT_CONFIG_COUNT").then_some(value))
        .map(|value| {
            value
                .to_str()
                .context("GIT_CONFIG_COUNT is not valid UTF-8")?
                .parse::<usize>()
                .context("GIT_CONFIG_COUNT is not a number")
        })
        .transpose()?
        .unwrap_or(0);
    let rewrites = [
        ("url.octo://github.com/.insteadOf", "git@github.com:"),
        ("url.octo://github.com/.insteadOf", "ssh://git@github.com/"),
        ("url.octo://git@git.sr.ht/.insteadOf", "git@git.sr.ht:"),
        (
            "url.octo://git@git.sr.ht/.insteadOf",
            "ssh://git@git.sr.ht/",
        ),
    ];
    let new_count = count
        .checked_add(rewrites.len())
        .context("too many ambient Git configuration entries")?;
    set_environment_value(environment, "GIT_CONFIG_COUNT", new_count.to_string());
    for (offset, (key, value)) in rewrites.into_iter().enumerate() {
        let index = count + offset;
        set_environment_value(environment, &format!("GIT_CONFIG_KEY_{index}"), key);
        set_environment_value(environment, &format!("GIT_CONFIG_VALUE_{index}"), value);
    }
    Ok(())
}

/// Puts the directories this agent host was told to use into the environment
/// its agents are spawned with.
///
/// `login_environment` starts from a cleared environment and a login shell,
/// so what comes back is whatever that shell chose and none of what this
/// agent host was named. An agent would then work in the XDG defaults under
/// HOME and read a Claude config home nobody named, agreeing with the agent
/// host only by luck. What the agent host resolved wins here; the two
/// directories it has no say over are passed on as it was started with them, or
/// left to the login shell when it was started without them.
fn apply_host_directories(
    environment: &mut Vec<(OsString, OsString)>,
    state_dir: &camino::Utf8Path,
    claude: &rho_claude::accounts::ClaudePaths,
) {
    // The state directory is `<XDG_STATE_HOME>/rho`.
    if let Some(state_home) = state_dir.parent() {
        set_environment_value(environment, "XDG_STATE_HOME", state_home.as_str());
    }
    set_environment_value(
        environment,
        "CLAUDE_CONFIG_DIR",
        claude.config_home().as_str(),
    );
    for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
        if let Some(value) = std::env::var_os(name) {
            set_environment_value(environment, name, value);
        }
    }
}

fn set_environment_value(
    environment: &mut Vec<(OsString, OsString)>,
    name: &str,
    value: impl Into<OsString>,
) {
    let value = value.into();
    if let Some((_, current)) = environment.iter_mut().find(|(key, _)| key == name) {
        *current = value;
    } else {
        environment.push((name.into(), value));
    }
}

#[derive(Clone, Default)]
struct PlatformSecrets {
    store: Arc<std::sync::Mutex<Option<Arc<secret_store::SecretStore>>>>,
}

impl PlatformSecrets {
    fn from_fd_store() -> Self {
        let secrets = Self::default();
        match secret_store::SecretStore::take_from_listen_fds(PLATFORM_SECRETS_FD_STORE_NAME) {
            Ok(Some(store)) => {
                tracing::info!("reclaimed platform secrets from fd store");
                *secrets.store.lock().expect("platform secrets lock") = Some(Arc::new(store));
            }
            Ok(None) => {}
            Err(error) => tracing::error!(%error, "reclaiming platform secrets fd"),
        }
        secrets
    }

    /// The store a predecessor left open at `fd`.
    fn handed(fd: i32) -> anyhow::Result<Self> {
        use std::os::fd::FromRawFd as _;
        // SAFETY: the predecessor left this fd open for us and nothing else
        // claims it.
        let store =
            secret_store::SecretStore::from_fd(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) });
        store.keep()?;
        let secrets = Self::default();
        *secrets.store.lock().expect("platform secrets lock") = Some(Arc::new(store));
        Ok(secrets)
    }

    fn current_store(&self) -> Option<Arc<secret_store::SecretStore>> {
        self.store.lock().expect("platform secrets lock").clone()
    }

    fn read(&self) -> anyhow::Result<BTreeMap<String, String>> {
        let store = self
            .current_store()
            .ok_or_else(|| anyhow::anyhow!("no platform secrets installed"))?;
        store.read().context("reading platform secrets")
    }

    fn get(&self, key: &str) -> anyhow::Result<String> {
        self.read()?
            .remove(key)
            .with_context(|| format!("{key} not among installed platform secrets"))
    }

    fn contains_nonempty(&self, key: &str) -> bool {
        self.read()
            .ok()
            .and_then(|secrets| secrets.get(key).cloned())
            .is_some_and(|value| !value.trim().is_empty())
    }

    fn install_merge(
        &self,
        secrets: impl IntoIterator<Item = (String, String)>,
    ) -> anyhow::Result<(Arc<secret_store::SecretStore>, bool)> {
        let mut merged = self.read().unwrap_or_default();
        for (key, value) in secrets {
            merged.insert(key, value);
        }
        let store = Arc::new(
            secret_store::SecretStore::create(&merged).context("sealing platform secrets")?,
        );
        let stashed = store
            .stash_in_fd_store(PLATFORM_SECRETS_FD_STORE_NAME)
            .context("stashing platform secrets in the systemd fd store")?;
        *self.store.lock().expect("platform secrets lock") = Some(store.clone());
        Ok((store, stashed))
    }
}

fn prepare_socket_path(socket_path: &Path, name: &str) -> anyhow::Result<()> {
    match std::fs::remove_file(socket_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error)
            .with_context(|| format!("remove stale {name} socket {}", socket_path.display())),
    }
}

fn lock_runtime_directory(
    paths: &rho_rpc::protocol::RuntimePaths,
) -> anyhow::Result<std::fs::File> {
    let path = paths.host_lock();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("open agent host runtime lock {}", path.display()))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        anyhow::bail!(
            "refusing to start: runtime directory {} is owned by another agent host (lock file {})",
            paths.directory().display(),
            path.display()
        );
    }
    Ok(lock)
}

struct RuntimeSockets {
    paths: rho_rpc::protocol::RuntimePaths,
    /// Octo's socket, bound with the others; served once the host can say
    /// which workset an agent is in ([`spawn_octo_server`]).
    octo: tokio::net::UnixListener,
    _lock: std::fs::File,
}

/// Serves Octo, whose every git request and pull request merge the
/// host's main-push gate weighs, by the workset of the agent it names.
fn spawn_octo_server(
    listener: tokio::net::UnixListener,
    services: &Services,
) -> anyhow::Result<()> {
    let github_api_url = url::Url::parse("https://api.github.com")?;
    let secrets = services.platform_secrets.clone();
    let token_provider: octo_server::TokenProvider =
        Arc::new(move || secrets.get("GITHUB_TOKEN").context("reading GITHUB_TOKEN"));
    let (db, main_pushes) = (services.db.clone(), services.main_pushes.clone());
    let gate: octo_server::Gate = Arc::new(move |agent, repo, access| {
        let pusher = agent
            .and_then(|agent| AgentId::from_encoded(&agent).ok())
            .and_then(|agent| {
                let workset = db.read().agent(agent)?.workset;
                Some(main_pushes::Pusher { agent, workset })
            });
        let main_pushes = main_pushes.clone();
        Box::pin(async move {
            let repo = rho_agent_hosts::protocol::Repo::parse(&repo)?;
            main_pushes
                .admit(pusher, &repo, access, rho_agent_types::UnixMs::now())
                .await
        })
    });
    let router = octo_server::router(token_provider, gate, github_api_url);
    tokio::spawn(async move {
        if let Err(error) = octo_server::serve(listener, router).await {
            tracing::error!(%error, "octo server stopped");
        }
    });
    Ok(())
}

fn spawn_slack_server(
    listener: tokio::net::UnixListener,
    secrets: PlatformSecrets,
) -> anyhow::Result<()> {
    let slack_api_url = url::Url::parse("https://slack.com/api/")?;
    let secret = |name: &'static str| -> slack_server::TokenProvider {
        let secrets = secrets.clone();
        Arc::new(move || secrets.get(name).with_context(|| format!("reading {name}")))
    };
    let events = Arc::new(slack_server::Events::default());
    tokio::spawn(slack_server::run_socket_mode(
        events.clone(),
        secret("SLACK_BOT_TOKEN"),
        secret("SLACK_APP_TOKEN"),
        slack_api_url.clone(),
    ));
    let router = slack_server::router(
        secret("SLACK_BOT_TOKEN"),
        secret("SLACK_APP_TOKEN"),
        slack_api_url,
        url::Url::parse("https://files.slack.com/")?,
        events,
    );
    tokio::spawn(async move {
        if let Err(error) = slack_server::serve(listener, router).await {
            tracing::error!(%error, "slack server stopped");
        }
    });
    Ok(())
}

/// Serves the Zulip API to agents, as the bot `rho zulip init` installs,
/// beside Slack: a host can serve both.
fn spawn_zulip_server(listener: tokio::net::UnixListener, secrets: PlatformSecrets) {
    let credentials: zulip_server::CredentialsProvider = Arc::new(move || {
        let read = |name| secrets.get(name).ok().map(|value| value.trim().to_owned());
        // A base URL: joining `api/v1/...` keeps a path such as `/chat/`.
        let mut site = url::Url::parse(&read("ZULIP_SITE")?).ok()?;
        if !site.path().ends_with('/') {
            site.set_path(&format!("{}/", site.path()));
        }
        let (email, api_key) = (read("ZULIP_EMAIL")?, read("ZULIP_API_KEY")?);
        (!email.is_empty() && !api_key.is_empty()).then_some(zulip_server::Credentials {
            site,
            email,
            api_key,
        })
    });
    let events = Arc::new(zulip_server::Events::default());
    tokio::spawn(zulip_server::run_event_queue(
        events.clone(),
        credentials.clone(),
    ));
    let router = zulip_server::router(credentials, events);
    tokio::spawn(async move {
        if let Err(error) = zulip_server::serve(listener, router).await {
            tracing::error!(%error, "zulip server stopped");
        }
    });
}

fn spawn_notion_server(listener: tokio::net::UnixListener, secrets: PlatformSecrets) {
    let read = secrets.clone();
    let router = notion_server::router(
        Arc::new(move |name| read.get(name)),
        Arc::new(move |rotated| secrets.install_merge(rotated).map(|_| ())),
        notion_server::Endpoints::notion(),
    );
    tokio::spawn(async move {
        if let Err(error) = notion_server::serve(listener, router).await {
            tracing::error!(%error, "notion server stopped");
        }
    });
}

fn spawn_google_server(listener: tokio::net::UnixListener, secrets: PlatformSecrets) {
    let router = google_server::router(
        Arc::new(move |name| secrets.get(name)),
        google_server::Endpoints::google(),
    );
    tokio::spawn(async move {
        if let Err(error) = google_server::serve(listener, router).await {
            tracing::error!(%error, "google server stopped");
        }
    });
}

/// The runtime directory, locked, with the proxies agents use listening in
/// it. The host itself listens over iroh; its IPC socket joins the
/// directory when the endpoint binds.
fn start_runtime_sockets(
    runtime_dir: Option<PathBuf>,
    secrets: PlatformSecrets,
) -> anyhow::Result<RuntimeSockets> {
    let paths = rho_rpc::protocol::RuntimePaths::new(runtime_dir)?;
    std::fs::create_dir_all(paths.directory()).context("create runtime directory")?;
    let lock = lock_runtime_directory(&paths)?;
    let octo_socket = paths.octo_socket();
    let slack_socket = paths.slack_socket();
    let zulip_socket = paths.zulip_socket();
    let notion_socket = paths.notion_socket();
    let google_socket = paths.google_socket();
    prepare_socket_path(&octo_socket, "octo")?;
    prepare_socket_path(&slack_socket, "slack")?;
    prepare_socket_path(&zulip_socket, "zulip")?;
    prepare_socket_path(&notion_socket, "notion")?;
    prepare_socket_path(&google_socket, "google")?;
    let octo = tokio::net::UnixListener::bind(&octo_socket)
        .with_context(|| format!("bind octo socket {}", octo_socket.display()))?;
    let slack_listener = tokio::net::UnixListener::bind(&slack_socket)
        .with_context(|| format!("bind slack socket {}", slack_socket.display()))?;
    let zulip_listener = tokio::net::UnixListener::bind(&zulip_socket)
        .with_context(|| format!("bind zulip socket {}", zulip_socket.display()))?;
    let notion_listener = tokio::net::UnixListener::bind(&notion_socket)
        .with_context(|| format!("bind notion socket {}", notion_socket.display()))?;
    let google_listener = tokio::net::UnixListener::bind(&google_socket)
        .with_context(|| format!("bind google socket {}", google_socket.display()))?;
    spawn_slack_server(slack_listener, secrets.clone())?;
    spawn_zulip_server(zulip_listener, secrets.clone());
    spawn_notion_server(notion_listener, secrets.clone());
    spawn_google_server(google_listener, secrets);
    Ok(RuntimeSockets {
        paths,
        octo,
        _lock: lock,
    })
}

pub use rho_fs_view::PathOverrides;

const FIND_DENY_ROOTS_ENV: &str = "FIND_DENY_ROOTS";

fn find_deny_roots() -> OsString {
    let home = dirs::home_dir().expect("home directory must be available");
    std::env::join_paths([PathBuf::from("/"), PathBuf::from("/nix/store"), home])
        .expect("protected root paths must not contain a path separator")
}

/// This must run before the Tokio runtime starts, because mutating the process
/// environment is not thread-safe.
pub fn configure_embedded_environment() {
    // SAFETY: called by rho-agent-host's main before it creates the Tokio
    // runtime.
    unsafe { std::env::set_var(FIND_DENY_ROOTS_ENV, find_deny_roots()) };
}

/// What a re-executed agent host inherits from its predecessor, in
/// [`HANDOFF_ENV`] as hex.
#[derive(senax_encoder::Encode, senax_encoder::Decode)]
struct Handoff {
    workers: Vec<rho_agent::host::Handed>,
    /// The platform secrets memfd, left open across exec.
    secrets: Option<i32>,
}

const HANDOFF_ENV: &str = "RHO_HANDOFF";

/// Takes a predecessor's handoff out of the environment, so no child
/// inherits it. Must run before the Tokio runtime starts, for the same
/// reason as [`configure_embedded_environment`].
pub fn take_handoff() -> Option<String> {
    let handoff = std::env::var(HANDOFF_ENV).ok();
    // SAFETY: called by rho-agent-host's main before it creates the Tokio
    // runtime.
    unsafe { std::env::remove_var(HANDOFF_ENV) };
    handoff
}

impl Handoff {
    fn decode(hex: &str) -> anyhow::Result<Self> {
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|at| {
                u8::from_str_radix(hex.get(at..at + 2).context("odd hex")?, 16).map_err(Into::into)
            })
            .collect::<anyhow::Result<Vec<u8>>>()?;
        senax_encoder::decode(&mut bytes::Bytes::from(bytes))
            .map_err(|error| anyhow::anyhow!("decode handoff: {error}"))
    }

    fn encode(&self) -> anyhow::Result<String> {
        let bytes = senax_encoder::encode(self)
            .map_err(|error| anyhow::anyhow!("encode handoff: {error}"))?;
        Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

#[derive(Clone, Debug, clap::Args)]
pub struct HostArgs {
    /// A predecessor's handoff; see [`take_handoff`].
    #[arg(skip)]
    pub handoff: Option<String>,
    /// Where local peers find this host and where the proxies agents use
    /// listen; `$XDG_RUNTIME_DIR/rho` by default. The host listens over
    /// iroh: a peer on this machine reaches it through the IPC socket here
    /// and is trusted; a remote one is enrolled once with
    /// `rho iroh approve --role client <code>` on this machine, or pairs
    /// with the link `rho` prints. The same endpoint gives agents their
    /// GCCP addresses, where agents of hosts approved with `--role gccp`
    /// reach them.
    #[arg(long = "runtime-dir")]
    pub runtime_dir: Option<PathBuf>,
    #[arg(long = "extra-before-path", env = "RHO_EXTRA_BEFORE_PATH")]
    pub extra_before_path: Option<OsString>,
    #[arg(long = "extra-after-path", env = "RHO_EXTRA_AFTER_PATH")]
    pub extra_after_path: Option<OsString>,
    /// Write a Dial9 CPU trace on shutdown (requires a frame-pointer build).
    #[arg(long, value_name = "FILE")]
    pub cpu_profile: Option<PathBuf>,
    /// Override the OpenAI Responses base URL (isolated QA providers).
    #[arg(long, value_name = "URL")]
    pub openai_base_url: Option<String>,
    /// Set ANTHROPIC_BASE_URL for Claude Code subprocesses.
    #[arg(long, value_name = "URL")]
    pub anthropic_base_url: Option<String>,
    /// The Claude config directory to run against, with accounts beside it
    /// as `<dir>-accounts`. Named outright by a rig, whose Claude state is
    /// its own; without it the agent host uses the user's, `$CLAUDE_CONFIG_DIR`
    /// or `~/.claude`. Deliberately not an `env =` argument: an agent host
    /// pointed at a rig's state directory picked the user's transcripts up
    /// out of the environment and rebuilt agent rows from them.
    #[arg(long, value_name = "DIR")]
    pub claude_config_dir: Option<camino::Utf8PathBuf>,
}

pub struct HostProfiler(Option<rho_profiling::CpuProfiler>);

impl HostProfiler {
    /// Start profiling before the async runtime creates worker threads.
    pub fn start(args: &mut HostArgs) -> anyhow::Result<Self> {
        Ok(Self(
            args.cpu_profile
                .take()
                .map(rho_profiling::CpuProfiler::start)
                .transpose()?,
        ))
    }

    pub fn finish(self, result: anyhow::Result<()>) -> anyhow::Result<()> {
        if let Some(profiler) = self.0 {
            match profiler.finish() {
                Ok(path) => eprintln!("rho-agent-host: wrote CPU profile to {}", path.display()),
                Err(error) if result.is_err() => {
                    eprintln!("rho-agent-host: failed to write CPU profile: {error:#}");
                }
                Err(error) => return Err(error.context("write agent host CPU profile")),
            }
        }
        result
    }
}

/// How long each phase of starting up or handing over took, for the log.
struct Phases {
    start: std::time::Instant,
    last: std::time::Instant,
    done: Vec<(&'static str, std::time::Duration)>,
}

impl Phases {
    fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            start: now,
            last: now,
            done: Vec::new(),
        }
    }

    fn mark(&mut self, phase: &'static str) {
        let now = std::time::Instant::now();
        self.done.push((phase, now - self.last));
        self.last = now;
    }
}

impl std::fmt::Display for Phases {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ms (",
            self.last.duration_since(self.start).as_millis()
        )?;
        for (index, (phase, took)) in self.done.iter().enumerate() {
            let separator = if index == 0 { "" } else { ", " };
            write!(f, "{separator}{phase} {} ms", took.as_millis())?;
        }
        write!(f, ")")
    }
}

pub async fn run(args: HostArgs) -> anyhow::Result<()> {
    let mut phases = Phases::new();
    let handoff = args.handoff.as_deref().map(Handoff::decode).transpose()?;
    if let Some(handoff) = &handoff {
        // Startup launches subprocesses before the pool can take over.
        for worker in &handoff.workers {
            worker
                .protect_channels()
                .context("protect inherited workset channels")?;
        }
    }
    let platform_secrets = match handoff.as_ref().and_then(|handoff| handoff.secrets) {
        Some(fd) => PlatformSecrets::handed(fd)?,
        None => PlatformSecrets::from_fd_store(),
    };
    rho_rpc::install_crypto_provider()?;
    let runtime = start_runtime_sockets(args.runtime_dir, platform_secrets.clone())?;

    // The agent host's own cwd must never matter: agents each carry their own
    // working directory. Park the process somewhere empty and read-only so
    // any code still depending on process cwd fails loudly.
    let _ = std::env::set_current_dir("/var/empty").or_else(|_| std::env::set_current_dir("/"));

    let db_path = default_db_path()?;
    // The state directory is resolved here, in the binary, and handed down.
    // Nothing below this line asks `dirs` for it: a library that resolves the
    // user's state directory reads the user's own files from a test.
    let state_dir = camino::Utf8PathBuf::try_from(
        db_path
            .parent()
            .context("the database path has no directory")?
            .to_owned(),
    )
    .context("the state directory is not valid UTF-8")?;
    // Resolved once, here, and passed down from this point: nothing below
    // reads `$HOME` or `$CLAUDE_CONFIG_DIR` for itself.
    let claude = match args.claude_config_dir.clone() {
        Some(dir) => rho_claude::accounts::ClaudePaths::at(dir),
        None => rho_claude::accounts::ClaudePaths::from_env()?,
    };
    eprintln!(
        "rho-agent-host: Claude configuration {}",
        claude.config_home()
    );

    let mut user_environment = login_environment()?;
    user_environment.push((FIND_DENY_ROOTS_ENV.into(), find_deny_roots()));
    user_environment.push((
        rho_rpc::protocol::RuntimePaths::RUNTIME_DIR_ENV.into(),
        runtime.paths.directory().as_os_str().to_owned(),
    ));
    // A login shell may carry GitHub credentials and gh configuration.
    // Agents use only Octo's host-held token.
    strip_github_environment(&mut user_environment);
    configure_octo_git_transport(&mut user_environment)?;
    if let Some(endpoint) = &args.anthropic_base_url {
        let parsed = url::Url::parse(endpoint).context("parse Anthropic base URL")?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "http" | "https"),
            "Anthropic base URL must use http or https"
        );
        anyhow::ensure!(
            parsed.host().is_some(),
            "Anthropic base URL must have a host"
        );
        set_environment_value(&mut user_environment, "ANTHROPIC_BASE_URL", endpoint);
    }
    apply_host_directories(&mut user_environment, &state_dir, &claude);
    let user_environment = rho_fs_view::UserEnvironment::new(user_environment);
    phases.mark("environment");

    let db = RhoDb::open(db_path);
    let inference = match args.openai_base_url {
        Some(endpoint) => {
            Accounts::new_with_config(
                db.clone(),
                rho_inference::InferenceConfig::with_responses_base_url(endpoint)?,
            )
            .await?
        }
        None => Accounts::new(db.clone()).await?,
    };
    phases.mark("database");
    let path_overrides = PathOverrides {
        before: args
            .extra_before_path
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default(),
        after: args
            .extra_after_path
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default(),
    };
    let quota_path_overrides = path_overrides.clone();
    // The mirror keeper keeps every mirror fetched so new agents start on
    // the remote's latest state; without it (no git on PATH, say) agents
    // get plain git and nothing is shared.
    let worksets = match rho_fs_view::Worksets::open(
        &state_dir,
        user_environment.clone(),
        path_overrides.clone(),
        rho_fs_view::StoreService::Serve(rho_fs_view::StoreRefresh::default()),
    )
    .await
    {
        Ok(worksets) => worksets,
        Err(error) => {
            eprintln!(
                "rho-agent-host: clone store server unavailable, clones fetch for themselves: {error:#}"
            );
            rho_fs_view::Worksets::open(
                &state_dir,
                user_environment.clone(),
                path_overrides,
                rho_fs_view::StoreService::None,
            )
            .await?
        }
    };
    phases.mark("worksets");
    run_devshell_daemon(&worksets);
    let (listener, iroh_auth) = rho_rpc::AuthenticatedIrohListener::bind(
        db.clone(),
        rho_rpc::protocol::IROH_ALPN,
        gccp::ALPN,
        &runtime.paths,
    )
    .await?;
    let routing_id = listener.routing_id();
    eprintln!(
        "rho-agent-host iroh endpoint: {}.{}",
        listener.endpoint_id().to_z32(),
        routing_id.to_z32(),
    );
    phases.mark("iroh");

    // The user's policy, read by each workset process at its start
    // (ARCH-agent-host). Resolved here, like the state directory.
    let init = dirs::config_dir()
        .and_then(|dir| Utf8PathBuf::try_from(dir.join("rho").join("init.py")).ok());
    let pool = AgentPool::new(
        db.clone(),
        Arc::new(inference.clone()),
        worksets,
        claude.clone(),
        init,
    )
    .await;
    // Before any workset runs: its agents' addresses are on this endpoint's ML-DSA-65 identity.
    pool.set_endpoint(rho_agent_types::EndpointId(*listener.endpoint_id().as_bytes()));
    if let Some(handoff) = handoff {
        pool.adopt(handoff.workers).await;
        phases.mark("adopt");
    }
    pool.replace_stale_worksets();
    pool.fail_interrupted_starts().await;
    pool.interrupt_lost_turns().await;
    let services = Arc::new(
        Services::new(
            db,
            inference,
            pool,
            claude.clone(),
            user_environment,
            platform_secrets,
        )
        .await?,
    );
    spawn_octo_server(runtime.octo, &services)?;
    spawn_inference_projection(Arc::clone(&services));
    // One probe per account: a subscription's headroom is the account's, and
    // agents move between accounts. The probe has no view to mount an
    // account into, so it names the account directory outright.
    for account in claude.list()? {
        let quota_environment = services.user_environment.clone();
        let quota_path_overrides = quota_path_overrides.clone();
        let account_dir = claude.account_dir(&account)?;
        usage::spawn_claude_quota_recorder(
            rho_claude_usage::spawn_poller(
                move || {
                    let mut command = tokio::process::Command::new("claude");
                    quota_environment.apply(&mut command);
                    let path = quota_environment
                        .get("PATH")
                        .context("user environment has no PATH")?;
                    command.env("PATH", quota_path_overrides.add_to(path));
                    command.env("CLAUDE_CONFIG_DIR", account_dir.as_str());
                    Ok(command)
                },
                default_db_path()?.with_file_name(format!("claude-quota-probe-{account}")),
            ),
            account,
            services.db.clone(),
            services.quota.clone(),
        );
    }

    let start_iroh = {
        let services = services.clone();
        let iroh_auth = iroh_auth.clone();
        move |listener| {
            let (shutdown, stopped) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(run_iroh_listener(
                services.clone(),
                listener,
                iroh_auth.clone(),
                stopped,
            ));
            (shutdown, task)
        }
    };
    let mut iroh_listener = Some(start_iroh(listener));
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    let mut upgrade = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined2())
        .context("register SIGUSR2 handler")?;
    phases.mark("services");
    // Read from this process's own /proc entry, which others may not read.
    let exe = std::env::current_exe().map_or_else(
        |error| format!("an unknown executable ({error})"),
        |exe| exe.display().to_string(),
    );
    eprintln!("rho-agent-host: ready in {phases}, running {exe}");

    loop {
        tokio::select! {
            _ = upgrade.recv() => {
                let error = reexec(&services, &mut iroh_listener).await;
                eprintln!("rho-agent-host: re-exec failed, carrying on: {error:#}");
                if iroh_listener.is_none() {
                    match rho_rpc::AuthenticatedIrohListener::bind(
                        services.db.clone(),
                        rho_rpc::protocol::IROH_ALPN,
                        gccp::ALPN,
                        &runtime.paths,
                    )
                    .await
                    {
                        Ok((listener, _)) => iroh_listener = Some(start_iroh(listener)),
                        Err(error) => eprintln!("rho-agent-host: iroh stays down: {error:#}"),
                    }
                }
            }
            result = &mut shutdown => {
                result?;
                break;
            }
            () = services.stop.notified() => break,
        }
    }
    if let Some((shutdown, listener)) = iroh_listener.take() {
        let _ = shutdown.send(());
        listener.await.context("close iroh listener")?;
    }
    services.pool.flush_agent_usage(None).await;
    Ok(())
}

/// Replaces this agent host with whatever binary its path now names, keeping
/// the pid: the workset processes, still its children, are handed over with
/// their agents, Python and commands running. Returns only on failure, with
/// everything carrying on here.
async fn reexec(
    services: &Services,
    iroh: &mut Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    )>,
) -> anyhow::Error {
    use std::os::unix::process::CommandExt as _;
    let mut phases = Phases::new();
    let workers = match services.pool.hand_over().await {
        Ok(workers) => workers,
        Err(error) => return error,
    };
    phases.mark("hand over");
    let error = async {
        services.pool.flush_agent_usage(None).await;
        phases.mark("usage");
        let secrets = services
            .platform_secrets
            .current_store()
            .map(|store| store.hand())
            .transpose()?;
        let handoff = Handoff { workers, secrets }.encode()?;
        let _settled = services.db.settle().await?;
        phases.mark("database");
        // Peers hear their connections close rather than wait out the idle
        // timeout.
        if let Some((shutdown, listener)) = iroh.take() {
            let _ = shutdown.send(());
            if tokio::time::timeout(std::time::Duration::from_secs(5), listener)
                .await
                .is_err()
            {
                eprintln!("rho-agent-host: iroh still closing after 5s; re-executing anyway");
            }
            phases.mark("iroh");
        }
        let mut args = std::env::args_os();
        let program = args.next().context("no argv[0]")?;
        eprintln!(
            "rho-agent-host: re-executing {} after {phases}",
            program.to_string_lossy()
        );
        // The systemd fd store's fds were claimed, so its numbers are stale.
        Err::<(), _>(anyhow::Error::from(
            std::process::Command::new(program)
                .args(args)
                .env(HANDOFF_ENV, handoff)
                .env_remove("LISTEN_PID")
                .env_remove("LISTEN_FDS")
                .env_remove("LISTEN_FDNAMES")
                .exec(),
        ))
    }
    .await
    .unwrap_err();
    if let Some(store) = services.platform_secrets.current_store() {
        let _ = store.keep();
    }
    services.pool.resume().await;
    error
}

async fn shutdown_signal() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .context("register SIGTERM handler")?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.context("wait for SIGINT"),
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await.context("wait for Ctrl-C")
    }
}

/// Serves application streams from connections already approved by
/// [`rho_rpc::AuthenticatedIrohListener`].
async fn run_iroh_listener(
    services: Arc<Services>,
    mut listener: rho_rpc::AuthenticatedIrohListener,
    iroh_auth: rho_iroh_auth::IrohAuth,
    mut shutdown: tokio::sync::oneshot::Receiver<()>,
) {
    // What agents send other harnesses leaves by this endpoint, so they see
    // this host's id.
    let routing_id = listener.routing_id();
    services.pool.set_transport(
        Arc::new(gccp::IrohTransport::new(
            listener.endpoint().clone(),
            services.db.clone(),
        )),
        &rho_agent::host::pool::RETRY_WAITS,
    );
    while let Some(accepted) = tokio::select! {
        accepted = listener.accept() => accepted,
        _ = &mut shutdown => None,
    } {
        let (connection, origin) = match accepted {
            Ok(rho_rpc::Accepted::Client(connection, origin)) => (connection, origin),
            // Another harness the user approved: it speaks GCCP and nothing
            // else.
            Ok(rho_rpc::Accepted::GccpHost(connection)) => {
                tokio::spawn(gccp::serve(services.pool.clone(), connection));
                continue;
            }
            Err(error) => {
                eprintln!("rho-agent-host iroh authentication error: {error:#}");
                continue;
            }
        };
        let services = services.clone();
        let iroh_auth = iroh_auth.clone();
        tokio::spawn(async move {
            let media = rho_rpc::media::Mux::new(connection.clone());
            let uni = media.clone();
            let uni_task = tokio::spawn(async move { uni.receive_uni().await });
            let caller = connection.remote_id();
            while let Ok((send, recv)) = connection.accept_bi().await {
                let services = services.clone();
                let media = media.clone();
                let iroh_auth = iroh_auth.clone();
                tokio::spawn(async move {
                    let result = async {
                        let Some((mut recv, send)) =
                            rho_rpc::accept_iroh_stream(&media, send, recv).await?
                        else {
                            return Ok(());
                        };
                        let open = tokio::time::timeout(
                            std::time::Duration::from_secs(10),
                            read_frame::<_, Open>(&mut recv),
                        )
                        .await
                        .map_err(|_| anyhow::anyhow!("iroh stream first frame timed out"))??;
                        let desktop_open = (open.protocol == Protocol::Desktop)
                            .then(|| open.unpack::<rho_desktop_client::protocol::Open>())
                            .transpose()?;
                        if let Some(rho_desktop_client::protocol::Open::Wayland {
                            media_id,
                            agent,
                            session,
                        }) = desktop_open
                        {
                            let transport = media.session(media_id)?;
                            send.set_priority(100)?;
                            let mut writer = rho_rpc::Writer::new(send);
                            write_frame(&mut writer, &Opened::Ready).await?;
                            return serve_wayland(
                                services, transport, recv, writer, agent, session,
                            )
                            .await;
                        }
                        if matches!(open.protocol, Protocol::Terminal | Protocol::Voice) {
                            send.set_priority(50)
                                .context("set iroh interactive stream priority")?;
                        }
                        let writer = rho_rpc::Writer::new(send);
                        serve_stream(
                            services,
                            iroh_auth,
                            routing_id,
                            caller,
                            origin,
                            open,
                            recv,
                            writer,
                        )
                        .await
                    }
                    .await;
                    if let Err(error) = result {
                        eprintln!("rho-agent-host iroh connection error: {error:#}");
                    }
                });
            }
            uni_task.abort();
        });
    }
    listener.close().await;
}

/// Everything the agent host owns that a connection may need: the agent pool,
/// the database, the stores, the locks and the brokers. It is not a
/// registry of agents — the pool is that — but the one bundle a connection
/// is handed so it does not carry a dozen handles of its own.
struct Services {
    pool: Arc<AgentPool>,
    db: RhoDb,
    /// Every device's sealed ledger, kept and passed between them.
    ledger: rho_ledger_server::LedgerServer,
    inference: Accounts,
    /// The database's machine seed, announced in `Ready` so clients can
    /// encode agent IDs.
    machine_seed: u64,
    /// The host's iroh identity: what names its log and its threads to
    /// every client, listening or not.
    endpoint: rho_agent_types::EndpointId,
    /// Sealed platform secret store used by Octo.
    platform_secrets: PlatformSecrets,
    /// Marked whenever a quota observation lands; every agents session
    /// tells its client the quota again.
    quota: tokio::sync::watch::Sender<()>,
    /// The snapshotted login environment, for terminal shells.
    user_environment: rho_fs_view::UserEnvironment,
    /// The Claude configuration this agent host runs against, resolved in
    /// `run`.
    claude: rho_claude::accounts::ClaudePaths,
    /// The main-push leases, and what agents' git reached and was refused.
    main_pushes: Arc<main_pushes::MainPushes>,
    /// At most one GUI owns the voice session's microphone and playback.
    voice_lease: Arc<TokioMutex<()>>,
    /// How many agents sessions are open: clients attached right now.
    sessions: std::sync::atomic::AtomicUsize,
    /// Asks the main loop to shut down as on `SIGTERM`.
    stop: tokio::sync::Notify,
}

impl Services {
    #[allow(clippy::too_many_arguments)]
    async fn new(
        db: RhoDb,
        inference: Accounts,
        pool: Arc<AgentPool>,
        claude: rho_claude::accounts::ClaudePaths,
        user_environment: rho_fs_view::UserEnvironment,
        platform_secrets: PlatformSecrets,
    ) -> anyhow::Result<Self> {
        let machine_seed = db.read().machine_seed();
        let endpoint = rho_agent_types::EndpointId(rho_rpc::server_endpoint_id(&db).await?);
        let ledger = rho_ledger_server::LedgerServer::open(db.clone()).await;
        let main_pushes = Arc::new(main_pushes::MainPushes::new(db.clone()));
        let registry = Self {
            pool,
            db,
            claude,
            ledger,
            inference,
            machine_seed,
            endpoint,
            platform_secrets,
            quota: tokio::sync::watch::channel(()).0,
            user_environment,
            main_pushes,
            voice_lease: Arc::new(TokioMutex::new(())),
            sessions: std::sync::atomic::AtomicUsize::new(0),
            stop: tokio::sync::Notify::new(),
        };
        Ok(registry)
    }

    fn auth_state(&self) -> AuthState {
        let state = self.inference.state();
        AuthState {
            namespaces: state.namespaces,
            disabled_namespaces: state.disabled_namespaces,
            active_namespace: state.active_namespace,
        }
    }

    /// An agent named by its id or a unique prefix of it, with or without
    /// a handle prefix (`eng-`) in front, which is presentation only.
    fn resolve_display_agent_id(&self, agent_id: &str) -> anyhow::Result<AgentId> {
        let text = agent_id.trim();
        let raw = text.split_once('-').map_or(text, |(_, raw)| raw);
        let read = self.db.read();
        let domain = rho_agent_types::AgentIdDomain(read.machine_seed());
        let resolved = match AgentId::from_prefix(raw, read.last_agent_counter() + 1, &domain)? {
            prefix_id::PrefixResolution::Unique(agent_id) => agent_id,
            prefix_id::PrefixResolution::Ambiguous { .. } => {
                anyhow::bail!("ambiguous agent id {agent_id}")
            }
            prefix_id::PrefixResolution::NotFound => {
                anyhow::bail!("no agent with id {agent_id}")
            }
        };
        anyhow::ensure!(
            read.agent(resolved).is_some(),
            "no agent with id {agent_id}"
        );
        Ok(resolved)
    }

    /// Where the agent works, as it sees it: its own directory, else its
    /// workset's root. A terminal beside it starts there.
    fn cwd_of(&self, agent: AgentId) -> anyhow::Result<Utf8PathBuf> {
        let read = self.db.read();
        let head = read.agent(agent).context("no such agent")?;
        if let Some(cwd) = rho_agent_types::agent_cwd(&head.spec.props) {
            return Ok(cwd.to_owned());
        }
        let workset = read.workset(head.workset).context("no such workset")?;
        Ok(rho_agent::host::pool::workset_root(&workset.kind))
    }

    /// Where the agent sees its files ([`agent_images::View`]): its
    /// directory, and its workset's directory at `/src` when the workset
    /// is mounted there.
    async fn view_of(&self, agent: AgentId) -> anyhow::Result<agent_images::View> {
        let cwd = self.cwd_of(agent)?;
        let (workset, kind) = {
            let read = self.db.read();
            let head = read.agent(agent).context("no such agent")?;
            let workset = read.workset(head.workset).context("no such workset")?;
            (head.workset, workset.kind)
        };
        let src = match kind {
            rho_agent_types::WorksetKind::Isolated => Some(
                self.pool
                    .worksets()
                    .open_workset(workset)
                    .await?
                    .root()
                    .to_owned(),
            ),
            rho_agent_types::WorksetKind::Host { .. } => None,
        };
        Ok(agent_images::View { cwd, src })
    }
}

/// One stream over any framed byte stream (an iroh bi-stream from a peer
/// the host trusts), serving what its first frame opened.
async fn serve_stream<R, W>(
    services: Arc<Services>,
    iroh_auth: rho_iroh_auth::IrohAuth,
    routing_id: iroh::RelayId,
    caller: iroh::EndpointId,
    origin: rho_rpc::ClientOrigin,
    open: Open,
    reader: R,
    writer: W,
) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    match open.protocol {
        Protocol::Worksets => agents::serve(services, open.unpack()?, reader, writer).await,
        Protocol::Chat => mail::serve(services, open.unpack()?, reader, writer).await,
        Protocol::LedgerLog => services.ledger.serve(reader, writer).await,
        Protocol::Desktop => desktop::serve(services, open.unpack()?, reader, writer).await,
        Protocol::Host => {
            host::serve(
                services,
                iroh_auth,
                routing_id,
                caller,
                origin,
                open.unpack()?,
                reader,
                writer,
            )
            .await
        }
        Protocol::Terminal => {
            agents::serve_terminals(services, open.unpack()?, reader, writer).await
        }
        // Voice is not in `product/`, so no window has a way to start it.
        // The host refuses it until it is; `realtime` stays built and tested.
        Protocol::Voice => {
            let mut writer = writer;
            write_frame(
                &mut writer,
                &rho_rtc::protocol::Opened::Refused {
                    reason: VOICE_OFF.to_owned(),
                },
            )
            .await?;
            anyhow::bail!(VOICE_OFF)
        }
    }
}

const VOICE_OFF: &str = "voice is off: this host does not serve voice sessions";

/// An inference state change moves the quota every session shows.
fn spawn_inference_projection(services: Arc<Services>) {
    let mut state = services.inference.subscribe();
    let services = Arc::downgrade(&services);
    tokio::spawn(async move {
        while state.changed().await.is_ok() {
            let Some(services) = services.upgrade() else {
                break;
            };
            let _ = state.borrow_and_update();
            services.quota.send_replace(());
        }
    });
}

/// Repo roots must be absolute (the agent host's cwd is meaningless by design):
/// agents start on host-made clones, so both workdir registration and
/// agent creation take repos. A leading `~` expands
/// to the agent host's home: clients may run on another machine, so path
/// interpretation belongs here.
fn expand_home(path: &Utf8Path) -> Option<Utf8PathBuf> {
    let rest = path.strip_prefix("~").ok()?;
    let home = Utf8PathBuf::try_from(dirs::home_dir()?).ok()?;
    Some(home.join(rest))
}

#[cfg(test)]
mod host_directory_tests {
    use std::ffi::OsString;

    use super::apply_host_directories;

    /// The environment an agent gets says where this agent host works, not
    /// where a login shell would have gone. A rig agent host's agent
    /// otherwise writes under the rig's HOME by XDG default and reads a
    /// Claude config home nobody named; the capture carries neither, and a
    /// stale value from the login shell has to lose to the agent host's.
    #[test]
    fn the_host_names_the_directories_its_agents_work_in() {
        let root = tempfile::tempdir().unwrap();
        let root = camino::Utf8Path::from_path(root.path()).unwrap();
        let state_dir = root.join("state").join("rho");
        let claude = rho_claude::accounts::ClaudePaths::at(root.join("config").join("claude"));

        let mut environment: Vec<(OsString, OsString)> = vec![
            ("PATH".into(), "/usr/bin".into()),
            // What a login shell left behind: the user's, not this agent host's.
            ("XDG_STATE_HOME".into(), "/home/someone/.local/state".into()),
        ];
        apply_host_directories(&mut environment, &state_dir, &claude);

        let value = |name: &str| {
            environment
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.to_string_lossy().into_owned())
        };
        assert_eq!(
            value("XDG_STATE_HOME").as_deref(),
            Some(root.join("state").as_str())
        );
        assert_eq!(
            value("CLAUDE_CONFIG_DIR").as_deref(),
            Some(root.join("config").join("claude").as_str())
        );
        assert_eq!(
            value("PATH").as_deref(),
            Some("/usr/bin"),
            "the rest is left alone"
        );
        // The two the agent host has no say over: passed on as it was started
        // with them, absent when it was started without them.
        for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
            assert_eq!(
                value(name),
                std::env::var_os(name).map(|value| value.to_string_lossy().into_owned()),
                "{name} is this process's own"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};
    use std::os::fd::AsRawFd as _;

    use super::{
        PlatformSecrets, configure_octo_git_transport, start_runtime_sockets,
        strip_github_environment,
    };

    #[test]
    fn github_credentials_and_gh_config_do_not_enter_agent_environment() {
        let mut environment = [
            ("GH_TOKEN", "ambient-gh-token"),
            ("GITHUB_TOKEN", "ambient-github-token"),
            ("GH_HOST", "enterprise.example"),
            ("GH_CONFIG_DIR", "/tmp/gh"),
            ("PATH", "/usr/bin"),
        ]
        .into_iter()
        .map(|(name, value)| (name.into(), value.into()))
        .collect();
        strip_github_environment(&mut environment);
        assert_eq!(
            environment,
            vec![(OsString::from("PATH"), OsString::from("/usr/bin"))]
        );
    }

    #[tokio::test]
    async fn an_explicit_runtime_directory_holds_the_runtime_files() {
        rho_rpc::install_crypto_provider().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let sockets =
            start_runtime_sockets(Some(runtime.path().join("qa")), PlatformSecrets::default())
                .unwrap();
        let paths = &sockets.paths;

        assert!(paths.octo_socket().exists());
        assert!(paths.slack_socket().exists());
        assert!(paths.zulip_socket().exists());
        assert!(paths.notion_socket().exists());
        assert!(paths.google_socket().exists());
        assert!(paths.host_lock().exists());
        assert!(!paths.browser_socket().exists());
        assert_eq!(
            std::fs::read_dir(runtime.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>(),
            [std::ffi::OsString::from("qa")]
        );
        drop(sockets);
    }

    #[tokio::test]
    async fn second_host_is_refused_while_first_holds_runtime_lock() {
        rho_rpc::install_crypto_provider().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let paths = rho_rpc::protocol::RuntimePaths::new(Some(runtime.path())).unwrap();
        let first =
            start_runtime_sockets(Some(runtime.path().to_owned()), PlatformSecrets::default())
                .unwrap();

        let error = match start_runtime_sockets(
            Some(runtime.path().to_owned()),
            PlatformSecrets::default(),
        ) {
            Ok(_) => panic!("second agent host acquired the runtime directory"),
            Err(error) => error,
        };
        let message = format!("{error:#}");

        assert!(
            message.contains(&paths.directory().display().to_string()),
            "{message}"
        );
        assert!(
            message.contains(&paths.host_lock().display().to_string()),
            "{message}"
        );
        drop(first);
    }

    #[tokio::test]
    async fn stale_socket_files_are_removed_and_rebound() {
        rho_rpc::install_crypto_provider().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let paths = rho_rpc::protocol::RuntimePaths::new(Some(runtime.path())).unwrap();
        drop(std::os::unix::net::UnixListener::bind(paths.octo_socket()).unwrap());

        let sockets =
            start_runtime_sockets(Some(runtime.path().to_owned()), PlatformSecrets::default())
                .unwrap();

        assert!(std::os::unix::net::UnixStream::connect(paths.octo_socket()).is_ok());
        drop(sockets);
    }

    #[tokio::test]
    async fn runtime_lock_remains_held_after_socket_setup_returns() {
        rho_rpc::install_crypto_provider().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let paths = rho_rpc::protocol::RuntimePaths::new(Some(runtime.path())).unwrap();
        let sockets =
            start_runtime_sockets(Some(runtime.path().to_owned()), PlatformSecrets::default())
                .unwrap();
        let contender = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(paths.host_lock())
            .unwrap();

        let result = unsafe { libc::flock(contender.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(result, -1);
        assert_eq!(
            std::io::Error::last_os_error().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(sockets);
    }

    fn environment_value<'a>(
        environment: &'a [(OsString, OsString)],
        name: &str,
    ) -> Option<&'a OsStr> {
        environment
            .iter()
            .find_map(|(key, value)| (key == name).then_some(value.as_os_str()))
    }

    #[test]
    fn ambient_octo_transport_appends_git_config_without_replacing_it() {
        let mut environment = vec![
            ("GIT_CONFIG_COUNT".into(), "1".into()),
            ("GIT_CONFIG_KEY_0".into(), "user.name".into()),
            ("GIT_CONFIG_VALUE_0".into(), "Example".into()),
        ];
        configure_octo_git_transport(&mut environment).unwrap();

        assert_eq!(
            environment_value(&environment, "GIT_CONFIG_COUNT"),
            Some(OsStr::new("5"))
        );
        assert_eq!(
            environment_value(&environment, "GIT_CONFIG_KEY_0"),
            Some(OsStr::new("user.name"))
        );
        assert_eq!(
            environment_value(&environment, "GIT_CONFIG_VALUE_0"),
            Some(OsStr::new("Example"))
        );
        assert_eq!(
            environment_value(&environment, "GIT_CONFIG_KEY_1"),
            Some(OsStr::new("url.octo://github.com/.insteadOf"))
        );
        assert_eq!(
            environment_value(&environment, "GIT_CONFIG_VALUE_1"),
            Some(OsStr::new("git@github.com:"))
        );
        assert_eq!(
            environment_value(&environment, "GIT_CONFIG_VALUE_2"),
            Some(OsStr::new("ssh://git@github.com/"))
        );
        assert_eq!(
            environment_value(&environment, "GIT_CONFIG_KEY_3"),
            Some(OsStr::new("url.octo://git@git.sr.ht/.insteadOf"))
        );
        assert_eq!(
            environment_value(&environment, "GIT_CONFIG_VALUE_3"),
            Some(OsStr::new("git@git.sr.ht:"))
        );
        assert_eq!(
            environment_value(&environment, "GIT_CONFIG_VALUE_4"),
            Some(OsStr::new("ssh://git@git.sr.ht/"))
        );
    }
}

/// Authenticate before reading even the media-open request. No video capture
/// exists until the authenticated desktop-open requests the fixed video track.
async fn serve_wayland<R, W>(
    services: Arc<Services>,
    transport: rho_rpc::media::Session,
    mut reader: R,
    mut writer: W,
    agent: String,
    name: String,
) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    use rho_desktop_proto::{Input, Packet, Request, Response};
    // Admit media to QUIC in small paced pieces. RPC/input uses other streams
    // and retains its priority; this does not replace QUIC congestion control.
    transport.set_send_rate(250_000);
    let result = async {
        let agent = services.resolve_display_agent_id(&agent)?;
        let process = services.pool.execution(agent).await?;
        #[cfg(not(target_os = "linux"))]
        anyhow::bail!("agent desktops require a Linux agent host");
        #[cfg(target_os = "linux")]
        {
            let rho_agent::WorksetReply::Desktop { socket } = process
                .action(rho_agent::WorksetAction::Desktop {
                    agent,
                    session: name,
                })
                .await?
            else {
                anyhow::bail!("unexpected desktop discovery reply");
            };
            let desktop = rho_desktop_proto::local::Desktop::open(&socket).await?;
            let mut control = desktop.control;
            // Desktop-open itself requests a fresh keyframe, including late
            // joins to a static desktop whose cached keyframe has
            // expired.
            anyhow::ensure!(
                matches!(
                    rho_desktop_proto::local::request(
                        &mut control,
                        Request::Input {
                            input: Input::Quality {
                                bitrate: 2_000_000,
                                keyframe: true
                            },
                        },
                    )
                    .await?,
                    Response::Done
                ),
                "unexpected desktop quality reply"
            );
            let from_gui = async {
                loop {
                    let (mut input, _) =
                        rho_rpc::read_frame::<_, Input>(&mut reader, 64 * 1024).await?;
                    if let Input::Feedback(feedback) = &mut input {
                        feedback.rtt_us = transport.rtt().as_micros() as u64;
                        if feedback.delivery_bps > 0 {
                            // Drain slightly ahead of measured delivery,
                            // separately from
                            // the source's reduced encoding target. New
                            // in-flight samples can
                            // discover a faster path without idle padding
                            // traffic.
                            let rate = feedback.delivery_bps.saturating_mul(11) / 80;
                            transport.set_send_rate(rate.clamp(16_000, 2_500_000));
                        }
                    }
                    anyhow::ensure!(
                        matches!(
                            rho_desktop_proto::local::request(
                                &mut control,
                                Request::Input { input }
                            )
                            .await?,
                            Response::Done
                        ),
                        "unexpected desktop input reply"
                    );
                }
                #[allow(unreachable_code)]
                Ok::<(), anyhow::Error>(())
            };
            let media = async {
                let origin = rho_desktop_media::media::origin();
                let local = rho_desktop_media::media::SessionGuard(
                    rho_desktop_media::media::local_client(desktop.media, origin.clone()).await?,
                );
                let remote = rho_desktop_media::media::publish(transport.clone(), &origin).await?;
                tokio::select! {
                    error=local.0.closed()=>anyhow::bail!("desktop media closed: {error}"),
                    _=remote.closed()=>Ok::<(),anyhow::Error>(()),
                }
            };
            tokio::select! {result=from_gui=>result,result=media=>result}
        }
    }
    .await;
    if let Err(error) = &result {
        let _ = rho_rpc::write_frame(&mut writer, &Packet::Error(format!("{error:#}")), 64 * 1024)
            .await;
    }
    result
}
