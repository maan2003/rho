//! The helper against a stand-in host: the real iroh listener and
//! protocol, with answers the test chooses.
use std::process::Stdio;
use std::time::Duration;

use rho_agent_hosts::protocol as host;
use rho_rpc::protocol::{Answer, RuntimePaths, read_frame, write_frame};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Answers that no PAT is held.
async fn serve(paths: RuntimePaths, db: std::path::PathBuf) -> anyhow::Result<()> {
    let (mut listener, _) = rho_rpc::AuthenticatedIrohListener::bind(
        rho_db::RhoDb::open(db),
        rho_rpc::protocol::IROH_ALPN,
        b"test/gccp".to_vec(),
        &paths,
    )
    .await?;
    while let Some(accepted) = listener.accept().await {
        let rho_rpc::Accepted::Client(connection, _) = accepted? else {
            continue;
        };
        tokio::spawn(async move {
            let media = rho_rpc::media::Mux::new(connection.clone());
            while let Ok((send, recv)) = connection.accept_bi().await {
                let media = media.clone();
                tokio::spawn(async move {
                    let Some((mut recv, send)) =
                        rho_rpc::accept_iroh_stream(&media, send, recv).await?
                    else {
                        return Ok(());
                    };
                    let open = read_frame::<_, rho_rpc::protocol::Open>(&mut recv).await?;
                    let mut writer = rho_rpc::Writer::new(send);
                    match open.unpack::<host::Open>()? {
                        host::Open::Request(host::Request::GitTransportPolicy(_)) => {
                            write_frame(&mut writer, &Answer::from(anyhow::Ok(false))).await?
                        }
                        other => anyhow::bail!("unexpected open: {other:?}"),
                    }
                    writer.shutdown().await?;
                    anyhow::Ok(())
                });
            }
        });
    }
    Ok(())
}

/// The helper asks the host whether it holds a GitHub token, and without
/// one stops with words that say so: no agent's git goes anywhere else.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_token_the_helper_says_so() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let xdg = temp.path().join("xdg");
    std::fs::create_dir(&xdg)?;
    std::fs::set_permissions(&xdg, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let paths = RuntimePaths::new(Some(temp.path().join("host")))?;
    std::fs::create_dir_all(paths.ipc_dir())?;
    let host = tokio::spawn(serve(paths.clone(), temp.path().join("host.redb")));
    while !paths.endpoint_file().exists() {
        anyhow::ensure!(
            !host.is_finished(),
            "stand-in host stopped: {:?}",
            host.await
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut helper = tokio::process::Command::new(env!("CARGO_BIN_EXE_git-remote-octo"))
        .args(["origin", "octo://git@github.com/acme/repo.git"])
        .env(RuntimePaths::RUNTIME_DIR_ENV, paths.directory())
        .env("XDG_RUNTIME_DIR", &xdg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stderr = String::new();
    let mut helper_stderr = helper.stderr.take().unwrap();
    let status = tokio::time::timeout(Duration::from_secs(20), async {
        helper_stderr.read_to_string(&mut stderr).await?;
        helper.wait().await
    })
    .await;
    let Ok(status) = status else {
        anyhow::bail!("the helper did not finish; it said: {stderr}");
    };
    let status = status?;
    assert!(!status.success());
    assert!(
        stderr.contains("this host holds no GitHub token"),
        "the helper did not hear the host's answer: {stderr}"
    );
    host.abort();
    Ok(())
}
