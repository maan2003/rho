use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use anyhow::{Context, Result};
use reqwest::Url;
use rho_agent_hosts::protocol as host;
use rho_agent_hosts::protocol::{
    GitCommit, GitDiff, GitIntent, GitPush, GitRefChange, GitRefUpdate, GitTransportPolicy,
    GitTransportRequest, MAX_PUSH_COMMITS, MAX_PUSH_DIFF_BYTES,
};
use rho_agent_types::AgentId;
use rho_rpc::protocol::Opened;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

fn main() -> Result<()> {
    // One runtime for the whole helper: the process's connection to the
    // host lives on the runtime that first dialed it (`rho_rpc`'s client),
    // and a later call on another would find it dead.
    let runtime = runtime()?;
    let result = run(&runtime);
    // A transport the remote ended leaves Git's stdin read on a blocking
    // thread, which nothing will finish.
    runtime.shutdown_background();
    result
}

fn run(runtime: &tokio::runtime::Runtime) -> Result<()> {
    let mut args = std::env::args().skip(1);
    let first = args.next().context("missing remote name")?;
    if first == "--bridge" {
        return run_bridge(runtime);
    }

    let remote_name = first;
    let url = args.next().context("missing Octo remote URL")?;
    let remote = parse_remote(&url)?;
    let pat_available = remote.github_http_eligible()
        && runtime.block_on(query_pat_available(&remote.request.host))?;

    if pat_available {
        run_http_helper(&remote_name, &remote)
    } else {
        run_raw_remote_helper(runtime, &remote_name, &remote)
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

#[derive(Clone, Debug)]
struct Remote {
    request: GitTransportRequest,
}

impl Remote {
    fn github_http_eligible(&self) -> bool {
        self.request.host == "github.com"
            && self.request.port == 22
            && self.request.user == "git"
            && self.request.repository.split('/').count() == 2
    }

    fn http_url(&self) -> Result<String> {
        anyhow::ensure!(
            self.github_http_eligible(),
            "PAT Git transport is only available for standard GitHub remotes"
        );
        let mut parts = self.request.repository.split('/');
        let owner = parts.next().unwrap();
        let repository = parts.next().unwrap().trim_end_matches(".git");
        Ok(format!("http://localhost/git/{owner}/{repository}.git"))
    }
}

async fn query_pat_available(host: &str) -> Result<bool> {
    let paths = rho_rpc::protocol::RuntimePaths::from_env()?;
    rho_rpc::protocol::client::call(
        &paths,
        GitTransportPolicy {
            host: host.to_owned(),
        },
    )
    .await
    .with_context(|| format!("ask the rho-agent-host in {}", paths.directory().display()))
}

fn run_raw_remote_helper(
    runtime: &tokio::runtime::Runtime,
    remote_name: &str,
    remote: &Remote,
) -> Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    run_raw_remote_helper_io(runtime, remote_name, remote, stdin.lock(), &mut stdout)
}

fn run_raw_remote_helper_io(
    runtime: &tokio::runtime::Runtime,
    remote_name: &str,
    remote: &Remote,
    input: impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    let mut lines = input.lines();
    let mut remote_refs = HashMap::new();
    let mut options = PushOptions::default();
    loop {
        let command = lines
            .next()
            .transpose()?
            .context("Git closed the remote-helper control channel")?;
        match command.as_str() {
            "capabilities" => {
                writeln!(output, "connect")?;
                writeln!(output, "push")?;
                writeln!(output, "option")?;
                writeln!(output)?;
                output.flush()?;
            }
            "connect git-upload-pack" => {
                drop(lines);
                return runtime.block_on(run_transport(remote.request.clone(), true));
            }
            "connect git-receive-pack" => {
                writeln!(output, "fallback")?;
                output.flush()?;
            }
            "list for-push" => {
                remote_refs = local_remote_refs(remote_name)?;
                let mut refs = remote_refs.iter().collect::<Vec<_>>();
                refs.sort_by_key(|(reference, _)| *reference);
                for (reference, object_id) in refs {
                    writeln!(output, "{object_id} {reference}")?;
                }
                writeln!(output)?;
                output.flush()?;
            }
            command if command.starts_with("option ") => {
                let accepted = raw_push_option_supported(command);
                options.record(command, accepted)?;
                writeln!(output, "{}", if accepted { "ok" } else { "unsupported" })?;
                output.flush()?;
            }
            command if command.starts_with("push ") => {
                let batch = collect_batch(command.to_owned(), &mut lines)?;
                let (pushes, has_protocol_options) = parse_push_batch(&batch)?;
                return run_ssh_send_pack(
                    remote_name,
                    remote,
                    &pushes,
                    &options,
                    has_protocol_options,
                    &remote_refs,
                    output,
                );
            }
            "" => return Ok(()),
            _ => anyhow::bail!("unsupported Git remote-helper command: {command}"),
        }
    }
}

fn raw_push_option_supported(command: &str) -> bool {
    let Some(option) = command.strip_prefix("option ") else {
        return false;
    };
    let (name, value) = option.split_once(' ').unwrap_or((option, ""));
    matches!(
        name,
        "dry-run" | "force" | "atomic" | "progress" | "verbosity" | "cas"
    ) || (name == "pushcert" && value == "false")
}

/// Git's receive-pack, run by `git send-pack` once the helper has planned
/// a push: it describes the push from the agent's repository and asks the
/// host, which holds it until the user answers.
fn run_bridge(runtime: &tokio::runtime::Runtime) -> Result<()> {
    let planned = std::env::var("RHO_GIT_UPDATES").context("RHO_GIT_UPDATES is missing")?;
    let planned = parse_planned_updates(&planned)?;
    let repository = Repository {
        git_dir: std::env::var_os("RHO_GIT_DIR")
            .context("RHO_GIT_DIR is missing")?
            .into(),
    };
    let remote = std::env::var("RHO_GIT_REMOTE").context("RHO_GIT_REMOTE is missing")?;
    let push = describe_push(&repository, tracking_remote(&remote), planned)?;
    let request = GitTransportRequest {
        host: std::env::var("RHO_GIT_HOST").context("RHO_GIT_HOST is missing")?,
        port: std::env::var("RHO_GIT_PORT")
            .context("RHO_GIT_PORT is missing")?
            .parse()
            .context("RHO_GIT_PORT is invalid")?,
        user: std::env::var("RHO_GIT_USER").context("RHO_GIT_USER is missing")?,
        repository: std::env::var("RHO_GIT_REPOSITORY").context("RHO_GIT_REPOSITORY is missing")?,
        intent: GitIntent::Push(push),
        agent: asking_agent(),
    };
    runtime.block_on(run_transport(request, false))
}

/// One ref a push sets, as the helper planned it: where the remote had it,
/// as this repository last saw, and the object it is pushed to. `None` is
/// no such ref there, or a deletion.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PlannedUpdate {
    reference: String,
    old: Option<String>,
    new: Option<String>,
}

/// The plan as it crosses into the bridge: a line per ref, `<old> <new>
/// <ref>`, with `-` for no object.
fn format_planned_updates(planned: &[PlannedUpdate]) -> String {
    let object = |object: &Option<String>| object.clone().unwrap_or_else(|| "-".to_owned());
    planned
        .iter()
        .map(|update| {
            format!(
                "{} {} {}",
                object(&update.old),
                object(&update.new),
                update.reference
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_planned_updates(value: &str) -> Result<Vec<PlannedUpdate>> {
    anyhow::ensure!(
        value.len() <= 3 * octo_types::MAX_RECEIVE_PACK_COMMAND_BYTES,
        "planned Git push is too large"
    );
    let object = |field: &str| -> Result<Option<String>> {
        match field {
            "-" => Ok(None),
            id => {
                anyhow::ensure!(
                    octo_types::valid_object_id(id),
                    "planned Git push is invalid"
                );
                Ok(Some(id.to_owned()))
            }
        }
    };
    let planned = value
        .lines()
        .map(|line| {
            let mut fields = line.split(' ');
            let (Some(old), Some(new), Some(reference), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                anyhow::bail!("planned Git push is invalid");
            };
            anyhow::ensure!(
                octo_types::valid_git_ref(reference),
                "planned Git push is invalid"
            );
            Ok(PlannedUpdate {
                reference: reference.to_owned(),
                old: object(old)?,
                new: object(new)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    anyhow::ensure!(!planned.is_empty(), "planned Git push is empty");
    anyhow::ensure!(
        planned
            .iter()
            .map(|update| &update.reference)
            .collect::<HashSet<_>>()
            .len()
            == planned.len(),
        "planned Git push sets a ref twice"
    );
    Ok(planned)
}

/// The helper's remote, when it names one whose remote-tracking refs say
/// what the remote has: not a bare URL.
fn tracking_remote(remote_name: &str) -> Option<&str> {
    octo_types::valid_git_ref(&format!("refs/remotes/{remote_name}/probe")).then_some(remote_name)
}

/// The agent's repository, as `git` reads it.
struct Repository {
    git_dir: PathBuf,
}

impl Repository {
    /// The repository the helper runs in, as Git told it.
    fn current() -> Result<Self> {
        let output = Command::new("git")
            .args(["rev-parse", "--absolute-git-dir"])
            .stderr(Stdio::inherit())
            .output()
            .context("find the Git repository")?;
        anyhow::ensure!(output.status.success(), "find the Git repository");
        let git_dir = String::from_utf8(output.stdout).context("Git directory is not UTF-8")?;
        Ok(Self {
            git_dir: git_dir.trim_end_matches('\n').into(),
        })
    }

    fn git(&self) -> Command {
        let mut command = Command::new("git");
        command
            .arg("--git-dir")
            .arg(&self.git_dir)
            .stdin(Stdio::null())
            .stderr(Stdio::inherit());
        command
    }

    fn read(&self, args: &[&str]) -> Result<String> {
        let output = self
            .git()
            .args(args)
            .output()
            .with_context(|| format!("run git {}", args[0]))?;
        anyhow::ensure!(
            output.status.success(),
            "git {} exited with {}",
            args[0],
            output.status
        );
        String::from_utf8(output.stdout).with_context(|| format!("git {} is not UTF-8", args[0]))
    }

    /// Whether git says yes (exit 0) or no (exit 1); anything else is an
    /// error.
    fn asks(&self, args: &[&str]) -> Result<bool> {
        let status = self
            .git()
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .with_context(|| format!("run git {}", args[0]))?;
        match status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => anyhow::bail!("git {} exited with {status}", args[0]),
        }
    }

    fn holds(&self, object: &str) -> bool {
        self.git()
            .args(["cat-file", "-e", object])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// What `args` prints, up to `limit` bytes: cut at the last whole line
    /// when there is more, which is left unread. Says whether it was cut.
    fn read_at_most(&self, args: &[&str], limit: usize) -> Result<(String, bool)> {
        let mut child = self
            .git()
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("run git {}", args[0]))?;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .context("git stdout unavailable")?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if text.len() <= limit {
            let status = child.wait()?;
            anyhow::ensure!(status.success(), "git {} exited with {status}", args[0]);
            return Ok((text, false));
        }
        let _ = child.kill();
        let _ = child.wait();
        text.truncate(text[..=limit].rfind('\n').map_or(0, |end| end + 1));
        Ok((text, true))
    }
}

/// What the push does, as the agent's repository says: each ref's change,
/// the commits it carries that the remote lacks, and the diff from what
/// the remote has, all bounded so that a huge push stays quick to read.
fn describe_push(
    repository: &Repository,
    remote: Option<&str>,
    planned: Vec<PlannedUpdate>,
) -> Result<GitPush> {
    // What the remote has, as far as this repository knows.
    let mut known: Vec<String> = match remote {
        Some(remote) => repository
            .read(&[
                "for-each-ref",
                "--format=%(objectname)",
                &format!("refs/remotes/{remote}/"),
            ])?
            .lines()
            .map(str::to_owned)
            .collect(),
        None => Vec::new(),
    };
    known.extend(
        planned
            .iter()
            .filter_map(|update| update.old.clone())
            .filter(|old| repository.holds(old)),
    );
    known.sort();
    known.dedup();

    let mut updates = Vec::with_capacity(planned.len());
    for PlannedUpdate {
        reference,
        old,
        new,
    } in planned
    {
        let change = match (old, new) {
            (old, None) => GitRefChange::Delete { old },
            (None, Some(new)) => GitRefChange::Create { new },
            (Some(old), Some(new)) if !repository.holds(&old) => GitRefChange::Force {
                old,
                new,
                dropped: None,
            },
            (Some(old), Some(new)) => {
                if repository.asks(&["merge-base", "--is-ancestor", &old, &new])? {
                    GitRefChange::FastForward { old, new }
                } else {
                    let dropped = repository
                        .read(&["rev-list", "--count", &old, "--not", &new])?
                        .trim()
                        .parse()
                        .context("git rev-list --count")?;
                    GitRefChange::Force {
                        old,
                        new,
                        dropped: Some(dropped),
                    }
                }
            }
        };
        updates.push(GitRefUpdate { reference, change });
    }

    let news: Vec<&str> = updates
        .iter()
        .filter_map(|update| update.change.new_object())
        .collect();
    let (commits, commit_count) = match news.is_empty() {
        true => (Vec::new(), 0),
        false => {
            let mut range = news.clone();
            range.push("--not");
            range.extend(known.iter().map(String::as_str));
            let count = repository
                .read(&[&["rev-list", "--count"][..], &range].concat())?
                .trim()
                .parse()
                .context("git rev-list --count")?;
            let max_count = format!("--max-count={MAX_PUSH_COMMITS}");
            let log = repository.read(
                &[
                    &[
                        "log",
                        "--no-color",
                        "--no-show-signature",
                        "--format=%h%x00%an%x00%at%x00%s",
                        &max_count,
                    ][..],
                    &range,
                ]
                .concat(),
            )?;
            (parse_commits(&log)?, count)
        }
    };

    let mut diffs = Vec::new();
    let mut left = MAX_PUSH_DIFF_BYTES;
    let mut diff_cut = false;
    for update in &updates {
        let (base, new) = match &update.change {
            GitRefChange::Delete { .. } => continue,
            GitRefChange::FastForward { old, new }
            | GitRefChange::Force {
                old,
                new,
                dropped: Some(_),
            } => (old.clone(), new),
            GitRefChange::Create { new } | GitRefChange::Force { new, .. } => {
                (fork_point(repository, new, &known)?, new)
            }
        };
        if left == 0 {
            diff_cut = true;
            break;
        }
        let (text, cut) = repository.read_at_most(
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--stat",
                "--summary",
                "--patch",
                &base,
                new,
            ],
            left,
        )?;
        left -= text.len();
        if !text.is_empty() {
            diffs.push(GitDiff {
                reference: update.reference.clone(),
                text,
            });
        }
        if cut {
            diff_cut = true;
            break;
        }
    }

    Ok(GitPush {
        updates,
        commits,
        commit_count,
        diffs,
        diff_cut,
    })
}

/// Where `new`'s history leaves what the remote has: the best common
/// ancestor with any of `known`, or the empty tree when it shares none.
fn fork_point(repository: &Repository, new: &str, known: &[String]) -> Result<String> {
    if !known.is_empty() {
        let mut args = vec!["merge-base", new];
        args.extend(known.iter().map(String::as_str));
        let output = repository
            .git()
            .args(&args)
            .output()
            .context("run git merge-base")?;
        match output.status.code() {
            Some(0) => {
                return Ok(String::from_utf8(output.stdout)
                    .context("git merge-base is not UTF-8")?
                    .trim()
                    .to_owned());
            }
            Some(1) => {}
            _ => anyhow::bail!("git merge-base exited with {}", output.status),
        }
    }
    Ok(repository
        .read(&["hash-object", "-t", "tree", "/dev/null"])?
        .trim()
        .to_owned())
}

/// `git log --format=%h%x00%an%x00%at%x00%s`, a commit a line.
fn parse_commits(log: &str) -> Result<Vec<GitCommit>> {
    log.lines()
        .map(|line| {
            let mut fields = line.split('\0');
            let (Some(short_id), Some(author), Some(at), Some(subject), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                anyhow::bail!("unexpected git log line");
            };
            Ok(GitCommit {
                short_id: short_id.to_owned(),
                author: author.to_owned(),
                authored_at: at.parse().context("git log author date")?,
                subject: subject.to_owned(),
            })
        })
        .collect()
}

async fn run_transport(request: GitTransportRequest, helper_handshake: bool) -> Result<()> {
    let paths = rho_rpc::protocol::RuntimePaths::from_env()?;
    let mut client = rho_rpc::protocol::client::Client::connect(&paths)
        .await
        .with_context(|| {
            format!(
                "connect to the rho-agent-host in {}",
                paths.directory().display()
            )
        })?;
    client
        .open(&host::Open::GitTransport {
            request: request.clone(),
        })
        .await?;
    // The user answers in their thread, whenever they come to it; the
    // agent may give the push up meanwhile.
    eprintln!(
        "rho: this waits for the user's approval in their thread; \
         `rho git withdraw` takes it back"
    );
    match client.recv().await? {
        Opened::Ready => {}
        Opened::Refused { reason } => anyhow::bail!("{reason}"),
    }

    if helper_handshake {
        let mut stdout = std::io::stdout();
        writeln!(stdout)?;
        stdout.flush()?;
    }

    let (host_read, host_write) = client.into_stream().into_split();
    let push = matches!(request.intent, GitIntent::Push(_));
    carry(
        host_read,
        host_write,
        tokio::io::stdin(),
        tokio::io::stdout(),
        push,
    )
    .await
}

/// Carries Git's side of a transport to the host and the remote's back.
/// Once the remote's side ends, as when the user's ssh fails, it has said
/// all it will: what Git still sends has nowhere to go, and Git, which may
/// be waiting for the remote to speak first, hears the end only when this
/// returns.
async fn carry<HR, HW, GR, GW>(
    mut host_read: HR,
    mut host_write: HW,
    mut git_read: GR,
    mut git_write: GW,
    push: bool,
) -> Result<()>
where
    HR: tokio::io::AsyncRead + Unpin,
    HW: tokio::io::AsyncWrite + Unpin,
    GR: tokio::io::AsyncRead + Unpin,
    GW: tokio::io::AsyncWrite + Unpin,
{
    let upload = async {
        if push {
            copy_validated_receive_pack(&mut git_read, &mut host_write).await?;
        } else {
            tokio::io::copy(&mut git_read, &mut host_write).await?;
        }
        host_write.shutdown().await?;
        anyhow::Ok(())
    };
    let download = async {
        tokio::io::copy(&mut host_read, &mut git_write).await?;
        git_write.shutdown().await?;
        anyhow::Ok(())
    };
    tokio::pin!(upload, download);
    tokio::select! {
        uploaded = &mut upload => {
            uploaded.context("carry Git's side to the host")?;
            download.await.context("carry the remote's side to Git")
        }
        downloaded = &mut download => downloaded.context("carry the remote's side to Git"),
    }
}

async fn copy_validated_receive_pack<R, W>(reader: &mut R, writer: &mut W) -> Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut prefix = Vec::new();
    loop {
        let mut chunk = [0_u8; 8192];
        let read = reader.read(&mut chunk).await?;
        anyhow::ensure!(read != 0, "truncated git receive-pack request");
        prefix.extend_from_slice(&chunk[..read]);
        match octo_types::parse_receive_pack_commands(&prefix) {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(error) => anyhow::bail!(error),
        }
    }
    writer.write_all(&prefix).await?;
    tokio::io::copy(reader, writer).await?;
    Ok(())
}

struct HttpHelper {
    child: Child,
    input: ChildStdin,
    output: std::io::BufReader<ChildStdout>,
}

/// The relocatable `rho-bin` archive's patched git-remote-http: in the agent
/// base installed beside this executable, where `rho_fs_view::bundled`
/// finds it.
fn bundled_remote_http() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let helper = exe
        .parent()?
        .parent()?
        .join("share/rho/agent-base/libexec/git-core/git-remote-http");
    helper.is_file().then_some(helper)
}

impl HttpHelper {
    fn spawn(remote_name: &str, remote: &Remote) -> Result<Self> {
        let socket = rho_rpc::protocol::RuntimePaths::from_env()?.octo_socket();
        let socket_type = socket
            .metadata()
            .with_context(|| format!("Octo socket is unavailable at {}", socket.display()))?
            .file_type();
        anyhow::ensure!(
            std::os::unix::fs::FileTypeExt::is_socket(&socket_type),
            "Octo socket path does not refer to a Unix socket"
        );
        let remote_http: PathBuf = std::env::var_os("OCTO_REMOTE_HTTP")
            .map(PathBuf::from)
            .or_else(|| option_env!("OCTO_REMOTE_HTTP").map(PathBuf::from))
            .or_else(bundled_remote_http)
            .context(
                "OCTO_REMOTE_HTTP is not set and git-remote-octo was built \
                 without Rho's patched git-remote-http",
            )?;
        anyhow::ensure!(
            Path::new(&remote_http).is_file(),
            "Rho's patched git-remote-http was not found at {}",
            remote_http.display()
        );
        let mut child = Command::new(remote_http)
            .arg(remote_name)
            .arg(remote.http_url()?)
            .env("GIT_HTTP_UNIX_SOCKET", socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("start Git's remote-http helper")?;
        let input = child
            .stdin
            .take()
            .context("remote-http stdin unavailable")?;
        let output = std::io::BufReader::new(
            child
                .stdout
                .take()
                .context("remote-http stdout unavailable")?,
        );
        Ok(Self {
            child,
            input,
            output,
        })
    }

    fn send_line(&mut self, line: &str) -> Result<()> {
        writeln!(self.input, "{line}")?;
        self.input.flush()?;
        Ok(())
    }

    fn read_line(&mut self) -> Result<String> {
        let mut line = String::new();
        anyhow::ensure!(
            self.output.read_line(&mut line)? != 0,
            "git-remote-http closed its protocol stream"
        );
        Ok(line.trim_end_matches(['\r', '\n']).to_owned())
    }

    fn relay_until_blank(&mut self, output: &mut impl Write) -> Result<()> {
        loop {
            let line = self.read_line()?;
            writeln!(output, "{line}")?;
            if line.is_empty() {
                output.flush()?;
                return Ok(());
            }
        }
    }

    fn relay_ref_list(
        &mut self,
        output: &mut impl Write,
        refs: &mut HashMap<String, String>,
    ) -> Result<()> {
        loop {
            let line = self.read_line()?;
            writeln!(output, "{line}")?;
            if line.is_empty() {
                output.flush()?;
                return Ok(());
            }
            let mut fields = line.split_ascii_whitespace();
            if let (Some(object_id), Some(reference)) = (fields.next(), fields.next())
                && matches!(object_id.len(), 40 | 64)
                && object_id.bytes().all(|byte| byte.is_ascii_hexdigit())
                && reference.starts_with("refs/")
            {
                refs.insert(reference.to_owned(), object_id.to_owned());
            }
        }
    }

    fn bridge_stateless_connect(self, output: &mut impl Write) -> Result<()> {
        let Self {
            mut child,
            mut input,
            output: mut child_output,
        } = self;
        anyhow::ensure!(
            relay_protocol_v2_message(&mut child_output, output, false)?,
            "git-remote-http closed before its protocol-v2 advertisement"
        );
        let stdin = std::io::stdin();
        let upload = std::thread::spawn(move || -> Result<()> {
            std::io::copy(&mut stdin.lock(), &mut input)
                .context("relay protocol-v2 requests to git-remote-http")?;
            Ok(())
        });
        let download = (|| -> Result<()> {
            while relay_protocol_v2_message(&mut child_output, output, true)? {}
            Ok(())
        })();
        let upload = upload
            .join()
            .map_err(|_| anyhow::anyhow!("protocol-v2 upload relay panicked"))?;
        let status = child.wait().context("wait for git-remote-http")?;
        download?;
        upload?;
        anyhow::ensure!(status.success(), "git-remote-http exited with {status}");
        Ok(())
    }
}

/// `git-remote-http` emits smart-HTTP payloads directly. Flush each complete
/// protocol-v2 message as it crosses the remote-helper boundary so Git can
/// start its next stateless RPC request without waiting for the stream to end.
fn relay_protocol_v2_message(
    input: &mut impl Read,
    output: &mut impl Write,
    response: bool,
) -> Result<bool> {
    let mut header = [0; 4];
    let read = input.read(&mut header).context("read protocol-v2 packet")?;
    if read == 0 {
        return Ok(false);
    }
    input
        .read_exact(&mut header[read..])
        .context("truncated protocol-v2 packet")?;

    let mut service_announcement = false;
    let mut flushes = 0;
    loop {
        output
            .write_all(&header)
            .context("write protocol-v2 packet")?;
        let length = usize::from_str_radix(
            std::str::from_utf8(&header).context("invalid protocol-v2 packet length")?,
            16,
        )
        .context("invalid protocol-v2 packet length")?;
        anyhow::ensure!(
            length == 0 || length >= 4 || length == 1 || length == 2,
            "invalid protocol-v2 packet length"
        );

        match length {
            0 => {
                flushes += 1;
                if !response && (!service_announcement || flushes == 2) {
                    output.flush().context("flush protocol-v2 advertisement")?;
                    return Ok(true);
                }
            }
            2 => {
                anyhow::ensure!(
                    response && flushes > 0,
                    "unexpected protocol-v2 response end"
                );
                output.flush().context("flush protocol-v2 response")?;
                return Ok(true);
            }
            1 => {}
            _ => {
                let mut payload = vec![0; length - 4];
                input
                    .read_exact(&mut payload)
                    .context("truncated protocol-v2 packet")?;
                service_announcement |= payload.starts_with(b"# service=");
                output
                    .write_all(&payload)
                    .context("write protocol-v2 packet")?;
            }
        }

        input
            .read_exact(&mut header)
            .context("truncated protocol-v2 packet")?;
    }
}

#[derive(Default)]
struct PushOptions {
    dry_run: bool,
    force: bool,
    atomic: bool,
    progress: Option<bool>,
    verbosity: u8,
    pushcert: Option<String>,
    push_options: Vec<String>,
    service_path: Option<String>,
    force_with_lease: HashMap<String, String>,
}

impl PushOptions {
    fn record(&mut self, command: &str, accepted: bool) -> Result<()> {
        if !accepted {
            return Ok(());
        }
        let Some(rest) = command.strip_prefix("option ") else {
            return Ok(());
        };
        let (name, value) = rest.split_once(' ').unwrap_or((rest, ""));
        match name {
            "dry-run" => self.dry_run = value == "true",
            "force" => self.force = value == "true",
            "atomic" => self.atomic = value == "true",
            "progress" => self.progress = Some(value == "true"),
            "verbosity" => self.verbosity = value.parse().unwrap_or(1).min(3),
            "pushcert" => self.pushcert = Some(value.to_owned()),
            "push-option" => self.push_options.push(value.to_owned()),
            "servpath" => self.service_path = Some(value.to_owned()),
            "cas" => {
                let (reference, expected) = value
                    .split_once(':')
                    .context("invalid force-with-lease option")?;
                anyhow::ensure!(
                    octo_types::valid_git_ref(reference)
                        && (expected.is_empty() || octo_types::valid_object_id(expected)),
                    "invalid force-with-lease option"
                );
                anyhow::ensure!(
                    self.force_with_lease
                        .insert(reference.to_owned(), expected.to_owned())
                        .is_none(),
                    "duplicate force-with-lease option"
                );
            }
            _ => {}
        }
        Ok(())
    }
}

fn run_http_helper(remote_name: &str, remote: &Remote) -> Result<()> {
    let mut helper = HttpHelper::spawn(remote_name, remote)?;
    let stdin = std::io::stdin();
    let mut commands = stdin.lock().lines();
    let mut stdout = std::io::stdout();
    let mut options = PushOptions::default();
    let mut remote_refs = HashMap::new();

    let first = commands
        .next()
        .transpose()?
        .context("Git closed the remote-helper control channel")?;
    anyhow::ensure!(
        first == "capabilities",
        "expected remote-helper capabilities"
    );
    helper.send_line(&first)?;
    loop {
        let capability = helper.read_line()?;
        if capability.is_empty() {
            writeln!(stdout)?;
            stdout.flush()?;
            break;
        }
        if capability != "get" {
            writeln!(stdout, "{capability}")?;
        }
    }

    while let Some(command) = commands.next().transpose()? {
        if command.is_empty() {
            return Ok(());
        }
        if command.starts_with("option ") {
            helper.send_line(&command)?;
            let response = helper.read_line()?;
            options.record(&command, response == "ok")?;
            writeln!(stdout, "{response}")?;
            stdout.flush()?;
            continue;
        }
        if matches!(command.as_str(), "list" | "list for-push") {
            helper.send_line(&command)?;
            if command == "list for-push" {
                remote_refs.clear();
                helper.relay_ref_list(&mut stdout, &mut remote_refs)?;
            } else {
                helper.relay_until_blank(&mut stdout)?;
            }
            continue;
        }
        if command.starts_with("fetch ") {
            let batch = collect_batch(command, &mut commands)?;
            send_batch(&mut helper, &batch)?;
            helper.relay_until_blank(&mut stdout)?;
            continue;
        }
        if matches!(
            command.as_str(),
            "stateless-connect git-upload-pack" | "stateless-connect git-receive-pack"
        ) {
            helper.send_line(&command)?;
            let response = helper.read_line()?;
            writeln!(stdout, "{response}")?;
            stdout.flush()?;
            if response.is_empty() {
                drop(commands);
                return helper.bridge_stateless_connect(&mut stdout);
            }
            continue;
        }
        if command.starts_with("push ") {
            let batch = collect_batch(command, &mut commands)?;
            let (pushes, has_protocol_options) = parse_push_batch(&batch)?;
            if pushes_use_http(&pushes) {
                send_batch(&mut helper, &batch)?;
                helper.relay_until_blank(&mut stdout)?;
                continue;
            }
            let _ = helper.child.kill();
            let _ = helper.child.wait();
            return run_ssh_send_pack(
                remote_name,
                remote,
                &pushes,
                &options,
                has_protocol_options,
                &remote_refs,
                &mut stdout,
            );
        }
        anyhow::bail!("unsupported git-remote-http command: {command}");
    }
    Ok(())
}

fn collect_batch(
    first: String,
    commands: &mut impl Iterator<Item = std::io::Result<String>>,
) -> Result<Vec<String>> {
    let mut batch = vec![first];
    loop {
        let line = commands
            .next()
            .transpose()?
            .context("truncated remote-helper command batch")?;
        if line.is_empty() {
            return Ok(batch);
        }
        batch.push(line);
    }
}

fn send_batch(helper: &mut HttpHelper, batch: &[String]) -> Result<()> {
    for command in batch {
        helper.send_line(command)?;
    }
    helper.send_line("")
}

struct PushCommand {
    refspec: String,
    destination: String,
}

fn local_remote_refs(remote_name: &str) -> Result<HashMap<String, String>> {
    const MAX_LOCAL_REMOTE_REFS: usize = 4096;
    let prefix = format!("refs/remotes/{remote_name}/");
    if !octo_types::valid_git_ref(&format!("{prefix}probe")) {
        return Ok(HashMap::new());
    }
    let output = Command::new("git")
        .args([
            "for-each-ref",
            &format!("--count={}", MAX_LOCAL_REMOTE_REFS + 1),
            "--format=%(objectname) %(refname)",
            &prefix,
        ])
        .output()
        .context("read local remote-tracking refs")?;
    anyhow::ensure!(
        output.status.success(),
        "read local remote-tracking refs: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let output =
        std::str::from_utf8(&output.stdout).context("local remote-tracking refs are not UTF-8")?;
    anyhow::ensure!(
        output.lines().count() <= MAX_LOCAL_REMOTE_REFS,
        "too many local remote-tracking refs"
    );
    let mut refs = HashMap::new();
    for line in output.lines() {
        let (object_id, reference) = line
            .split_once(' ')
            .context("invalid local remote-tracking ref")?;
        let suffix = reference
            .strip_prefix(&prefix)
            .context("local remote-tracking ref escaped its namespace")?;
        if suffix == "HEAD" {
            continue;
        }
        let destination = format!("refs/heads/{suffix}");
        anyhow::ensure!(
            octo_types::valid_object_id(object_id) && octo_types::valid_git_ref(&destination),
            "invalid local remote-tracking ref"
        );
        refs.insert(destination, object_id.to_owned());
    }
    Ok(refs)
}

fn pushes_use_http(pushes: &[PushCommand]) -> bool {
    !pushes.is_empty()
        && pushes
            .iter()
            .all(|push| octo_types::agent_pushable_ref(&push.destination))
}

fn force_leases(
    pushes: &[PushCommand],
    options: &PushOptions,
    remote_refs: &HashMap<String, String>,
) -> Result<Vec<String>> {
    anyhow::ensure!(
        options
            .force_with_lease
            .keys()
            .all(|reference| pushes.iter().any(|push| &push.destination == reference)),
        "force-with-lease names a ref outside the push batch"
    );
    Ok(pushes
        .iter()
        .filter_map(|push| {
            if let Some(expected) = options.force_with_lease.get(&push.destination) {
                return Some(format!(
                    "--force-with-lease={}:{}",
                    push.destination, expected
                ));
            }
            let refspec = push.refspec.strip_prefix('+').unwrap_or(&push.refspec);
            let source = refspec
                .split_once(':')
                .map(|(source, _)| source)
                .unwrap_or("");
            (options.force || push.refspec.starts_with('+') || source.is_empty()).then(|| {
                let expected = remote_refs
                    .get(&push.destination)
                    .map(String::as_str)
                    .unwrap_or("");
                format!("--force-with-lease={}:{}", push.destination, expected)
            })
        })
        .collect())
}

fn send_pack_refspecs(pushes: &[PushCommand], force_all: bool) -> Vec<&str> {
    pushes
        .iter()
        .map(|push| {
            if force_all || push.refspec.starts_with('+') {
                push.refspec.strip_prefix('+').unwrap_or(&push.refspec)
            } else {
                push.refspec.as_str()
            }
        })
        .collect()
}

fn parse_push_batch(batch: &[String]) -> Result<(Vec<PushCommand>, bool)> {
    let mut pushes = Vec::new();
    let mut destinations = HashSet::new();
    let mut has_protocol_options = false;
    for command in batch {
        let Some(refspec) = command.strip_prefix("push ") else {
            has_protocol_options = true;
            continue;
        };
        let refspec_without_force = refspec.strip_prefix('+').unwrap_or(refspec);
        let (_, destination) = refspec_without_force
            .split_once(':')
            .context("invalid remote-helper push refspec")?;
        anyhow::ensure!(
            octo_types::valid_git_ref(destination),
            "invalid push destination ref"
        );
        anyhow::ensure!(
            destinations.insert(destination.to_owned()),
            "duplicate push destination ref"
        );
        pushes.push(PushCommand {
            refspec: refspec.to_owned(),
            destination: destination.to_owned(),
        });
    }
    anyhow::ensure!(!pushes.is_empty(), "empty remote-helper push batch");
    let plan_len = pushes.iter().try_fold(0_usize, |length, push| {
        length.checked_add(push.destination.len() + 1)
    });
    anyhow::ensure!(
        plan_len.is_some_and(|length| length <= octo_types::MAX_RECEIVE_PACK_COMMAND_BYTES),
        "planned Git ref list is too large"
    );
    Ok((pushes, has_protocol_options))
}

fn run_ssh_send_pack(
    remote_name: &str,
    remote: &Remote,
    pushes: &[PushCommand],
    options: &PushOptions,
    has_protocol_options: bool,
    remote_refs: &HashMap<String, String>,
    output: &mut impl Write,
) -> Result<()> {
    if options
        .pushcert
        .as_deref()
        .is_some_and(|value| value != "false")
        || !options.push_options.is_empty()
        || options.service_path.is_some()
        || has_protocol_options
    {
        for push in pushes {
            writeln!(
                output,
                "error {} client SSH transport does not support signed pushes or push options",
                push.destination
            )?;
        }
        writeln!(output)?;
        output.flush()?;
        return Ok(());
    }

    let repository = Repository::current()?;
    let planned = plan_updates(&repository, pushes, remote_refs)?;
    let executable = std::env::current_exe().context("resolve git-remote-octo executable")?;
    let receive_pack = format!("{} --bridge", shell_quote(&executable.to_string_lossy()));
    let mut command = Command::new("git");
    command
        .arg("send-pack")
        .arg("--helper-status")
        .arg(format!("--receive-pack={receive_pack}"));
    if options.dry_run {
        command.arg("--dry-run");
    }
    if options.atomic {
        command.arg("--atomic");
    }
    if let Some(progress) = options.progress {
        command.arg(if progress {
            "--progress"
        } else {
            "--no-progress"
        });
    }
    for _ in 1..options.verbosity {
        command.arg("--verbose");
    }
    command.args(force_leases(pushes, options, remote_refs)?);
    command
        .arg(".")
        .args(send_pack_refspecs(pushes, options.force))
        .env("RHO_GIT_HOST", &remote.request.host)
        .env("RHO_GIT_PORT", remote.request.port.to_string())
        .env("RHO_GIT_USER", &remote.request.user)
        .env("RHO_GIT_REPOSITORY", &remote.request.repository)
        .env("RHO_GIT_UPDATES", format_planned_updates(&planned))
        .env("RHO_GIT_DIR", &repository.git_dir)
        .env("RHO_GIT_REMOTE", remote_name)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());

    let result = command
        .output()
        .context("run git send-pack over client SSH")?;
    output.write_all(&result.stdout)?;
    if !result.status.success() && result.stdout.is_empty() {
        for push in pushes {
            writeln!(
                output,
                "error {} SSH send-pack exited with {}",
                push.destination, result.status
            )?;
        }
    }
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

/// Each ref the push sets: where the remote had it, as `remote_refs` say,
/// and the object its source names now. Git's send-pack resolves the same
/// sources a moment later; a window carries the push only if they agree.
fn plan_updates(
    repository: &Repository,
    pushes: &[PushCommand],
    remote_refs: &HashMap<String, String>,
) -> Result<Vec<PlannedUpdate>> {
    pushes
        .iter()
        .map(|push| {
            let refspec = push.refspec.strip_prefix('+').unwrap_or(&push.refspec);
            let source = refspec.split_once(':').map_or("", |(source, _)| source);
            let new = match source {
                "" => None,
                source => Some(
                    repository
                        .read(&["rev-parse", "--verify", "--end-of-options", source])
                        .with_context(|| format!("resolve {source}"))?
                        .trim()
                        .to_owned(),
                ),
            };
            Ok(PlannedUpdate {
                reference: push.destination.clone(),
                old: remote_refs.get(&push.destination).cloned(),
                new,
            })
        })
        .collect()
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn parse_remote(value: &str) -> Result<Remote> {
    anyhow::ensure!(
        !value
            .split('/')
            .any(|component| matches!(component, "." | "..")),
        "invalid SSH Git repository path"
    );
    let url =
        Url::parse(value).context("Octo remote must be octo://[USER@]HOST[:PORT]/REPOSITORY")?;
    if url.scheme() != "octo"
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        anyhow::bail!("Octo remote must be octo://[USER@]HOST[:PORT]/REPOSITORY");
    }
    let host = url
        .host_str()
        .filter(|host| valid_host(host))
        .context("invalid or missing SSH Git host")?;
    let user = if url.username().is_empty() {
        "git"
    } else {
        url.username()
    };
    anyhow::ensure!(user == "git", "invalid SSH Git user");
    let repository = url.path().trim_start_matches('/');
    let repository = repository.strip_suffix(".git").unwrap_or(repository);
    anyhow::ensure!(
        octo_types::valid_ssh_repository(host, repository),
        "invalid SSH Git repository path"
    );

    Ok(Remote {
        request: GitTransportRequest {
            host: host.to_owned(),
            port: url.port().unwrap_or(22),
            user: user.to_owned(),
            repository: repository.to_owned(),
            intent: GitIntent::Fetch,
            agent: asking_agent(),
        },
    })
}

/// The agent whose shell runs this helper, which the user's approval
/// prompt names. Outside an agent's shell, or with a value that is no
/// agent id, nobody.
fn asking_agent() -> Option<AgentId> {
    AgentId::from_encoded(&std::env::var("RHO_AGENT_ID").ok()?).ok()
}

fn valid_host(value: &str) -> bool {
    matches!(value, "github.com" | "git.sr.ht")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_compatibility_remote() {
        let remote = parse_remote("octo://github.com/acme/project-name.git").unwrap();
        assert!(remote.github_http_eligible());
        assert_eq!(remote.request.repository, "acme/project-name");
        assert_eq!(
            remote.http_url().unwrap(),
            "http://localhost/git/acme/project-name.git"
        );
    }

    #[test]
    fn rejects_non_allowlisted_ssh_remote() {
        assert!(parse_remote("octo://git@git.example.test/team/project").is_err());
    }

    #[test]
    fn parses_sourcehut_remote() {
        let remote = parse_remote("octo://git@git.sr.ht/~alice/project.git").unwrap();
        assert!(!remote.github_http_eligible());
        assert_eq!(remote.request.host, "git.sr.ht");
        assert_eq!(remote.request.user, "git");
        assert_eq!(remote.request.repository, "~alice/project");
    }

    #[test]
    fn rejects_unsafe_remote_fields() {
        for value in [
            "octo://gitlab.example",
            "octo://user:password@git.example/repo",
            "octo://git.example/../repo",
            "octo://git.example/-oProxyCommand=bad",
            "octo://root@github.com/acme/repo",
            "octo://deploy@git.sr.ht/~alice/repo",
            "octo://git@git.sr.ht/alice/repo",
            "https://github.com/acme/repo",
        ] {
            assert!(parse_remote(value).is_err(), "accepted {value}");
        }
    }

    #[test]
    fn routes_push_batches_by_destination_ref() {
        let (branches, options) = parse_push_batch(&[
            "push HEAD:refs/heads/feature/x".to_owned(),
            "push :refs/heads/rho/old".to_owned(),
        ])
        .unwrap();
        assert!(!options);
        assert!(pushes_use_http(&branches));

        for protected in [
            "push +HEAD:refs/heads/master",
            "push :refs/heads/main",
            "push HEAD:refs/tags/v1",
        ] {
            let (pushes, _) = parse_push_batch(&[protected.to_owned()]).unwrap();
            assert!(!pushes_use_http(&pushes), "routed {protected} over HTTP");
        }

        let (mixed, options) = parse_push_batch(&[
            "push HEAD:refs/heads/feature/x".to_owned(),
            "push HEAD:refs/heads/main".to_owned(),
            "option unknown value".to_owned(),
        ])
        .unwrap();
        assert!(options);
        assert!(!pushes_use_http(&mixed));

        for invalid in [
            vec![
                "push HEAD:refs/heads/main".to_owned(),
                "push HEAD:refs/heads/main".to_owned(),
            ],
            vec!["push HEAD:refs/heads/../main".to_owned()],
        ] {
            assert!(parse_push_batch(&invalid).is_err());
        }
    }

    #[test]
    fn accepts_only_send_pack_options_the_routed_path_preserves() {
        for command in [
            "option dry-run true",
            "option force true",
            "option atomic true",
            "option progress false",
            "option verbosity 2",
            "option pushcert false",
            "option cas refs/heads/main:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "option cas refs/heads/new:",
        ] {
            assert!(raw_push_option_supported(command), "rejected {command}");
        }
        for command in [
            "option pushcert true",
            "option push-option ci.skip",
            "option servpath git-receive-pack",
        ] {
            assert!(!raw_push_option_supported(command), "accepted {command}");
        }
    }

    #[tokio::test]
    async fn transport_ends_with_the_remote_while_git_still_waits() {
        // Git's send-pack waits for the remote to speak first and never
        // closes its side; the remote's side ends without a word.
        let (_git, helper_in) = tokio::io::duplex(1024);
        let (helper_out, mut git_hears) = tokio::io::duplex(1024);
        let (host, helper_host) = tokio::io::duplex(1024);
        drop(host);
        let (host_read, host_write) = tokio::io::split(helper_host);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            carry(host_read, host_write, helper_in, helper_out, true),
        )
        .await
        .expect("the transport outlived the remote")
        .unwrap();
        let mut heard = Vec::new();
        git_hears.read_to_end(&mut heard).await.unwrap();
        assert!(heard.is_empty());
    }

    #[tokio::test]
    async fn transport_relays_the_remote_in_full_before_it_ends() {
        let (_git, helper_in) = tokio::io::duplex(1024);
        let (helper_out, mut git_hears) = tokio::io::duplex(1 << 20);
        let (mut host, helper_host) = tokio::io::duplex(64);
        let said = (0..100_000u32).map(|i| i as u8).collect::<Vec<_>>();
        let remote = {
            let said = said.clone();
            tokio::spawn(async move {
                host.write_all(&said).await.unwrap();
                host.shutdown().await.unwrap();
                // The host's stream stays open for reading, as an iroh
                // stream half-closed by the remote does.
                host
            })
        };
        let (host_read, host_write) = tokio::io::split(helper_host);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            carry(host_read, host_write, helper_in, helper_out, false),
        )
        .await
        .expect("the transport outlived the remote")
        .unwrap();
        let _host = remote.await.unwrap();
        let mut heard = Vec::new();
        git_hears.read_to_end(&mut heard).await.unwrap();
        assert_eq!(heard, said);
    }

    #[test]
    fn no_pat_receive_pack_falls_back_to_plannable_push_protocol() {
        let remote = parse_remote("octo://github.com/acme/library.git").unwrap();
        let input = b"capabilities\nconnect git-receive-pack\nlist for-push\n\n";
        let mut output = Vec::new();
        run_raw_remote_helper_io(
            &runtime().unwrap(),
            "octo://github.com/acme/library.git",
            &remote,
            &input[..],
            &mut output,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "connect\npush\noption\n\nfallback\n\n"
        );
    }

    #[test]
    fn validates_the_plan_crossing_the_send_pack_bridge() {
        let (a, b) = ("a".repeat(40), "b".repeat(64));
        let planned = vec![
            PlannedUpdate {
                reference: "refs/heads/main".to_owned(),
                old: Some(a.clone()),
                new: Some(a.clone()),
            },
            PlannedUpdate {
                reference: "refs/tags/v1".to_owned(),
                old: None,
                new: Some(b.clone()),
            },
            PlannedUpdate {
                reference: "refs/heads/old".to_owned(),
                old: None,
                new: None,
            },
        ];
        let crossing = format_planned_updates(&planned);
        assert_eq!(
            crossing,
            format!("{a} {a} refs/heads/main\n- {b} refs/tags/v1\n- - refs/heads/old")
        );
        assert_eq!(parse_planned_updates(&crossing).unwrap(), planned);
        for invalid in [
            String::new(),
            format!("- {a} refs/heads/main\n- {a} refs/heads/main"),
            format!("- {a} refs/heads/../main"),
            format!("- {a}"),
            format!("- {a} refs/heads/main extra"),
            "- abc refs/heads/main".to_owned(),
        ] {
            assert!(
                parse_planned_updates(&invalid).is_err(),
                "accepted {invalid:?}"
            );
        }
    }

    /// A repository in a temporary directory, with commits whose author
    /// and dates are fixed.
    struct Scratch {
        _directory: tempfile::TempDir,
        repository: Repository,
        clock: std::cell::Cell<i64>,
    }

    impl Scratch {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let git_dir = directory.path().join("repo.git");
            let scratch = Self {
                repository: Repository { git_dir },
                _directory: directory,
                clock: std::cell::Cell::new(1_764_000_000),
            };
            scratch.git(&["init", "--quiet", "--bare", "--initial-branch=main"]);
            scratch
        }

        fn git(&self, args: &[&str]) -> String {
            let at = format!("{} +0000", self.clock.get());
            let output = self
                .repository
                .git()
                .args(args)
                .env("GIT_AUTHOR_NAME", "Ada Lovelace")
                .env("GIT_AUTHOR_EMAIL", "ada@example.com")
                .env("GIT_COMMITTER_NAME", "Ada Lovelace")
                .env("GIT_COMMITTER_EMAIL", "ada@example.com")
                .env("GIT_AUTHOR_DATE", &at)
                .env("GIT_COMMITTER_DATE", &at)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        }

        /// A commit on `parent` whose tree holds `files`, a minute after
        /// the last.
        fn commit(&self, parent: Option<&str>, subject: &str, files: &[(&str, &str)]) -> String {
            self.clock.set(self.clock.get() + 60);
            let entries: String = files
                .iter()
                .map(|(name, text)| {
                    let blob = self.blob(text);
                    format!("100644 blob {blob}\t{name}\n")
                })
                .collect();
            let tree = self.with_stdin(&["mktree"], &entries);
            let mut args = vec!["commit-tree", &tree, "-m", subject];
            if let Some(parent) = parent {
                args.extend(["-p", parent]);
            }
            self.git(&args)
        }

        fn blob(&self, text: &str) -> String {
            self.with_stdin(&["hash-object", "-w", "--stdin"], text)
        }

        fn with_stdin(&self, args: &[&str], input: &str) -> String {
            let mut child = self
                .repository
                .git()
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        }
    }

    fn planned(reference: &str, old: Option<&str>, new: Option<&str>) -> PlannedUpdate {
        PlannedUpdate {
            reference: reference.to_owned(),
            old: old.map(str::to_owned),
            new: new.map(str::to_owned),
        }
    }

    /// The push the card shows: each ref's change as the repository sees
    /// it, the commits the remote lacks newest first, and the diff from
    /// what the remote has; a deletion carries no diff.
    #[test]
    fn describes_a_push_from_the_agents_repository() {
        let scratch = Scratch::new();
        let base = scratch.commit(None, "Start", &[("clock.rs", "tick\n")]);
        let fix = scratch.commit(Some(&base), "Fix the clock", &[("clock.rs", "tock\n")]);
        let test = scratch.commit(
            Some(&fix),
            "Test the clock",
            &[("clock.rs", "tock\n"), ("test.rs", "assert\n")],
        );
        let abandoned = scratch.commit(Some(&base), "Old idea", &[("idea.rs", "x\n")]);
        scratch.git(&["update-ref", "refs/remotes/origin/main", &base]);
        scratch.git(&["update-ref", "refs/remotes/origin/rewrite", &abandoned]);
        scratch.git(&["update-ref", "refs/heads/main", &test]);
        scratch.git(&["update-ref", "refs/heads/rewrite", &fix]);

        let (pushes, _) = parse_push_batch(&[
            "push refs/heads/main:refs/heads/main".to_owned(),
            "push +refs/heads/rewrite:refs/heads/rewrite".to_owned(),
            format!("push {test}:refs/tags/v1"),
            "push :refs/heads/gone".to_owned(),
        ])
        .unwrap();
        let remote_refs = HashMap::from([
            ("refs/heads/main".to_owned(), base.clone()),
            ("refs/heads/rewrite".to_owned(), abandoned.clone()),
            ("refs/heads/gone".to_owned(), base.clone()),
        ]);
        let planned = plan_updates(&scratch.repository, &pushes, &remote_refs).unwrap();
        let push = describe_push(&scratch.repository, Some("origin"), planned).unwrap();

        let change = |reference: &str| {
            push.updates
                .iter()
                .find(|update| update.reference == reference)
                .unwrap()
                .change
                .clone()
        };
        assert_eq!(
            change("refs/heads/main"),
            GitRefChange::FastForward {
                old: base.clone(),
                new: test.clone()
            }
        );
        assert_eq!(
            change("refs/heads/rewrite"),
            GitRefChange::Force {
                old: abandoned.clone(),
                new: fix.clone(),
                dropped: Some(1),
            }
        );
        assert_eq!(
            change("refs/tags/v1"),
            GitRefChange::Create { new: test.clone() }
        );
        assert_eq!(
            change("refs/heads/gone"),
            GitRefChange::Delete {
                old: Some(base.clone())
            }
        );

        assert_eq!(push.commit_count, 2, "Start is on the remote already");
        let commits: Vec<(&str, &str, i64)> = push
            .commits
            .iter()
            .map(|commit| {
                assert!(test.starts_with(&commit.short_id) || fix.starts_with(&commit.short_id));
                (
                    commit.subject.as_str(),
                    commit.author.as_str(),
                    commit.authored_at,
                )
            })
            .collect();
        assert_eq!(
            commits,
            [
                ("Test the clock", "Ada Lovelace", 1_764_000_180),
                ("Fix the clock", "Ada Lovelace", 1_764_000_120),
            ]
        );

        let diffs: Vec<&str> = push
            .diffs
            .iter()
            .map(|diff| diff.reference.as_str())
            .collect();
        assert_eq!(
            diffs,
            ["refs/heads/main", "refs/heads/rewrite", "refs/tags/v1"]
        );
        let main = &push.diffs[0].text;
        assert!(
            main.starts_with(" clock.rs | 2 +-\n test.rs  | 1 +\n"),
            "{main}"
        );
        assert!(main.contains(" create mode 100644 test.rs\n"), "{main}");
        assert!(main.contains("\n-tick\n+tock\n"), "{main}");
        let rewrite = &push.diffs[1].text;
        assert!(
            rewrite.contains(" delete mode 100644 idea.rs\n"),
            "{rewrite}"
        );
        assert_eq!(
            push.diffs[2].text, *main,
            "a new tag's diff starts where it leaves what the remote has"
        );
        assert!(!push.diff_cut);
    }

    /// A ref the remote had at an object this repository never fetched
    /// is forced, by an unknown number of commits; a push whose history
    /// shares nothing with the remote diffs from the empty tree.
    #[test]
    fn describes_what_the_repository_cannot_know() {
        let scratch = Scratch::new();
        let only = scratch.commit(None, "Everything", &[("all.rs", "all\n")]);
        let unseen = "f".repeat(40);
        let push = describe_push(
            &scratch.repository,
            None,
            vec![planned("refs/heads/main", Some(&unseen), Some(&only))],
        )
        .unwrap();
        assert_eq!(
            push.updates[0].change,
            GitRefChange::Force {
                old: unseen,
                new: only,
                dropped: None
            }
        );
        assert_eq!(push.commit_count, 1);
        assert!(push.diffs[0].text.contains("\n+all\n"));
    }

    /// A huge push keeps its stat and stops its patch at the bound, on a
    /// whole line, and says it stopped.
    #[test]
    fn cuts_a_huge_diff_at_the_bound() {
        let scratch = Scratch::new();
        let base = scratch.commit(None, "Start", &[("small.rs", "a\n")]);
        let lines: String = (0..20_000).map(|line| format!("line {line}\n")).collect();
        let big = scratch.commit(Some(&base), "Generate", &[("big.txt", &lines)]);
        let commits: Vec<String> = (0..MAX_PUSH_COMMITS + 5)
            .scan(big.clone(), |parent, n| {
                *parent = scratch.commit(
                    Some(parent),
                    &format!("Step {n}"),
                    &[("big.txt", &lines), ("n", &format!("{n}\n"))],
                );
                Some(parent.clone())
            })
            .collect();
        let push = describe_push(
            &scratch.repository,
            None,
            vec![
                planned(
                    "refs/heads/main",
                    Some(&base),
                    commits.last().map(String::as_str),
                ),
                planned("refs/heads/other", Some(&base), Some(&big)),
            ],
        )
        .unwrap();
        assert_eq!(push.commit_count, MAX_PUSH_COMMITS as u64 + 6);
        assert_eq!(push.commits.len(), MAX_PUSH_COMMITS);
        assert_eq!(
            push.commits[0].subject,
            format!("Step {}", MAX_PUSH_COMMITS + 4)
        );
        assert!(push.diff_cut);
        assert_eq!(push.diffs.len(), 1, "the second ref's diff did not fit");
        let text = &push.diffs[0].text;
        assert!(text.len() <= MAX_PUSH_DIFF_BYTES);
        assert!(text.len() > MAX_PUSH_DIFF_BYTES - 100, "{}", text.len());
        assert!(text.starts_with(" big.txt  | 20000 +"), "{}", &text[..80]);
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn shell_quotes_receive_pack_program() {
        assert_eq!(shell_quote("/tmp/a'b"), "'/tmp/a'\\''b'");
    }

    #[test]
    fn forced_updates_and_deletions_preserve_exact_expectations() {
        let (pushes, _) = parse_push_batch(&[
            "push +HEAD:refs/heads/main".to_owned(),
            "push :refs/heads/old".to_owned(),
            "push HEAD:refs/heads/new".to_owned(),
        ])
        .unwrap();
        let old = "a".repeat(40);
        let refs = HashMap::from([
            ("refs/heads/main".to_owned(), old.clone()),
            ("refs/heads/new".to_owned(), old.clone()),
        ]);
        assert_eq!(
            force_leases(&pushes, &PushOptions::default(), &refs).unwrap(),
            vec![
                format!("--force-with-lease=refs/heads/main:{old}"),
                "--force-with-lease=refs/heads/old:".to_owned(),
            ]
        );
        assert_eq!(
            send_pack_refspecs(&pushes, false),
            vec![
                "HEAD:refs/heads/main",
                ":refs/heads/old",
                "HEAD:refs/heads/new"
            ]
        );
    }

    #[test]
    fn explicit_force_with_lease_options_survive_transport_selection() {
        let (pushes, _) = parse_push_batch(&[
            "push HEAD:refs/heads/main".to_owned(),
            "push HEAD:refs/heads/new".to_owned(),
        ])
        .unwrap();
        let expected = "a".repeat(40);
        let mut options = PushOptions::default();
        options
            .record(&format!("option cas refs/heads/main:{expected}"), true)
            .unwrap();
        options.record("option cas refs/heads/new:", true).unwrap();
        assert_eq!(
            force_leases(&pushes, &options, &HashMap::new()).unwrap(),
            [
                format!("--force-with-lease=refs/heads/main:{expected}"),
                "--force-with-lease=refs/heads/new:".to_owned(),
            ]
        );
    }

    #[test]
    fn stateless_connect_relays_and_flushes_v2_messages() {
        let advertisement = b"001e# service=git-upload-pack\n0000000eversion 2\n0000";
        let mut output = Vec::new();
        assert!(relay_protocol_v2_message(&mut &advertisement[..], &mut output, false).unwrap());
        assert_eq!(output, advertisement);

        let response = b"0009hello00000002";
        output.clear();
        assert!(relay_protocol_v2_message(&mut &response[..], &mut output, true).unwrap());
        assert_eq!(output, response);
    }
}
