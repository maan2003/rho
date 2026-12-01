//! Git's remote helper for `octo://` remotes, which the host's Git
//! configuration rewrites every GitHub ssh remote to. It hands Git to the
//! patched `git-remote-http`, aimed at the host's Octo, which carries the
//! git with the host's GitHub token and asks the host's gate about every
//! request: fetches and branch pushes pass, and `main`, `master` and tags
//! only under a lease the user granted (`product/agents.md`, `rule a main
//! push needs a lease`). Each request names the agent whose shell runs
//! this, so the gate knows its workset.

use std::ffi::OsString;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use reqwest::Url;
use rho_agent_hosts::protocol::{GitTransportPolicy, Repo};
use rho_agent_types::AgentId;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let remote_name = args.next().context("missing remote name")?;
    let url = args.next().context("missing Octo remote URL")?;
    let repo = parse_remote(&url)?;
    // One runtime for the one call: the process's connection to the host
    // lives on the runtime that dialed it.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let token = runtime.block_on(query_pat_available())?;
    runtime.shutdown_background();
    anyhow::ensure!(
        token,
        "this host holds no GitHub token, so agents reach no GitHub repository; \
         the user installs one with `rho github`"
    );
    Err(remote_http(&remote_name, &repo, asking_agent())?.exec()).context("start git-remote-http")
}

async fn query_pat_available() -> Result<bool> {
    let paths = rho_rpc::protocol::RuntimePaths::from_env()?;
    rho_rpc::protocol::client::call(
        &paths,
        GitTransportPolicy {
            host: "github.com".to_owned(),
        },
    )
    .await
    .with_context(|| format!("ask the rho-agent-host in {}", paths.directory().display()))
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

/// Git's own remote helper for `repo` through Octo's socket, naming
/// `agent` on every request.
fn remote_http(remote_name: &str, repo: &Repo, agent: Option<AgentId>) -> Result<Command> {
    let socket = rho_rpc::protocol::RuntimePaths::from_env()?.octo_socket();
    let socket_type = socket
        .metadata()
        .with_context(|| format!("Octo socket is unavailable at {}", socket.display()))?
        .file_type();
    anyhow::ensure!(
        std::os::unix::fs::FileTypeExt::is_socket(&socket_type),
        "Octo socket path does not refer to a Unix socket"
    );
    let program: PathBuf = std::env::var_os("OCTO_REMOTE_HTTP")
        .map(PathBuf::from)
        .or_else(|| option_env!("OCTO_REMOTE_HTTP").map(PathBuf::from))
        .or_else(bundled_remote_http)
        .context(
            "OCTO_REMOTE_HTTP is not set and git-remote-octo was built \
             without Rho's patched git-remote-http",
        )?;
    anyhow::ensure!(
        Path::new(&program).is_file(),
        "Rho's patched git-remote-http was not found at {}",
        program.display()
    );
    let mut command = Command::new(program);
    command
        .arg(remote_name)
        .arg(format!("http://localhost/git/{repo}.git"))
        .env("GIT_HTTP_UNIX_SOCKET", socket);
    if let Some(agent) = agent {
        let count = std::env::var_os("GIT_CONFIG_COUNT");
        for (name, value) in agent_header(count.as_deref(), agent)? {
            command.env(name, value);
        }
    }
    Ok(command)
}

/// The Git configuration that sends Octo's agent header with every
/// request, after the `GIT_CONFIG_COUNT` entries already in the
/// environment.
fn agent_header(
    count: Option<&std::ffi::OsStr>,
    agent: AgentId,
) -> Result<Vec<(String, OsString)>> {
    let count: usize = match count {
        Some(count) => count
            .to_str()
            .context("GIT_CONFIG_COUNT is not valid UTF-8")?
            .parse()
            .context("GIT_CONFIG_COUNT is not a number")?,
        None => 0,
    };
    Ok(vec![
        (
            "GIT_CONFIG_COUNT".to_owned(),
            (count + 1).to_string().into(),
        ),
        (format!("GIT_CONFIG_KEY_{count}"), "http.extraHeader".into()),
        (
            format!("GIT_CONFIG_VALUE_{count}"),
            format!("x-rho-agent: {}", agent.encoded()).into(),
        ),
    ])
}

/// The GitHub repository an `octo://github.com/<owner>/<name>` remote
/// names. Octo reaches GitHub and nothing else.
fn parse_remote(value: &str) -> Result<Repo> {
    const FORM: &str = "Octo remote must be octo://[git@]github.com/OWNER/NAME";
    let url = Url::parse(value).context(FORM)?;
    if url.scheme() != "octo"
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port().is_some()
        || !matches!(url.username(), "" | "git")
    {
        anyhow::bail!(FORM);
    }
    anyhow::ensure!(
        url.host_str() == Some("github.com"),
        "agents reach GitHub repositories alone, through the host's Octo; \
         {value} is elsewhere"
    );
    Repo::parse(url.path().trim_start_matches('/')).map_err(anyhow::Error::msg)
}

/// The agent whose shell runs this helper, which Octo's gate weighs. Outside
/// an agent's shell, or with a value that is no agent id, nobody.
fn asking_agent() -> Option<AgentId> {
    AgentId::from_encoded(&std::env::var("RHO_AGENT_ID").ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_remotes() {
        for remote in [
            "octo://github.com/acme/project-name.git",
            "octo://git@github.com/Acme/Project-Name",
        ] {
            assert_eq!(parse_remote(remote).unwrap().as_str(), "acme/project-name");
        }
    }

    /// What is not one GitHub repository is refused, sourcehut included,
    /// which went through the user's ssh login once.
    #[test]
    fn rejects_every_other_remote() {
        for value in [
            "octo://gitlab.example",
            "octo://git@git.sr.ht/~alice/project.git",
            "octo://user:password@github.com/acme/repo",
            "octo://github.com/../repo",
            "octo://github.com/acme/repo/extra",
            "octo://github.com:2222/acme/repo",
            "octo://root@github.com/acme/repo",
            "https://github.com/acme/repo",
        ] {
            assert!(parse_remote(value).is_err(), "accepted {value}");
        }
    }

    /// The header goes after the configuration the environment already
    /// carries, which the host set, and does not replace it.
    #[test]
    fn the_agent_header_follows_the_ambient_configuration() {
        let agent = AgentId::from_counter(7, &rho_agent_types::AgentIdDomain(7)).unwrap();
        let header = agent_header(Some("5".as_ref()), agent).unwrap();
        assert_eq!(
            header,
            [
                ("GIT_CONFIG_COUNT".to_owned(), OsString::from("6")),
                (
                    "GIT_CONFIG_KEY_5".to_owned(),
                    OsString::from("http.extraHeader")
                ),
                (
                    "GIT_CONFIG_VALUE_5".to_owned(),
                    OsString::from(format!("x-rho-agent: {}", agent.encoded())),
                ),
            ]
        );
        assert_eq!(agent_header(None, agent).unwrap()[1].0, "GIT_CONFIG_KEY_0");
        assert!(agent_header(Some("many".as_ref()), agent).is_err());
    }
}
