//! The machine part of the agent host, [`rho_rpc::protocol::Protocol::Host`]:
//! main-push leases and administration.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use rho_agent_hosts::protocol::{
    AllowMainPushes, DebugReport, ForgetSavepoints, GccpApprove, GccpContact, GccpHost, GccpList,
    GccpRemove, GccpState, GitTransportPolicy, GuiTelemetryUpload, IrohApprove, IrohDevice,
    IrohDevices, IrohPair, IrohRevoke, IrohTrustInMemory, NameDevice, Open, PlatformSecretsSet,
    PlatformStatus, Request, RevokeMainPushes, Snapshot,
};
use rho_rpc::ClientOrigin;
use rho_rpc::protocol::{Answer, Call, write_frame};

use crate::main_pushes::MainPushes;
use crate::{Services, debug};

/// Serves one host stream, whichever kind its opening frame asked for.
pub(crate) async fn serve<R, W>(
    services: Arc<Services>,
    iroh_auth: rho_iroh_auth::IrohAuth,
    caller: iroh::EndpointId,
    origin: ClientOrigin,
    open: Open,
    reader: R,
    mut writer: W,
) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    match open {
        Open::MainPushes => serve_main_pushes(&services.main_pushes, reader, writer).await,
        Open::Request(request) => {
            serve_call(&services, &iroh_auth, caller, origin, request, &mut writer).await
        }
    }
}

/// A window hearing what the host knows of main pushes: all of it now, and
/// again on each change, until it closes the stream.
async fn serve_main_pushes<R, W>(
    main_pushes: &MainPushes,
    mut reader: R,
    mut writer: W,
) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let mut changed = main_pushes.subscribe();
    loop {
        changed.mark_unchanged();
        let heard = main_pushes.heard(rho_agent_types::UnixMs::now());
        write_frame(&mut writer, &heard).await?;
        tokio::select! {
            closed = rho_rpc::protocol::read_frame_optional::<_, ()>(&mut reader) => {
                return closed.map(|_| ());
            }
            changed = changed.changed() => changed?,
        }
    }
}

/// Grants a lease, from a window that reached the host over the network
/// alone: an agent's tools reach it over this machine's IPC socket, and
/// an agent must never mint or extend its own lease
/// (`specs/SPEC-main-push-leases.md`).
async fn allow_main_pushes(
    main_pushes: &MainPushes,
    origin: ClientOrigin,
    AllowMainPushes {
        workset,
        repo,
        until,
    }: AllowMainPushes,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        origin == ClientOrigin::Network,
        "main pushes are allowed only from a window that reaches this host over the network, \
         never from this machine, where agents run"
    );
    main_pushes.allow(workset, repo, until).await;
    Ok(())
}

/// Answers one call with its handler's reply: the call names the reply's
/// type, so no arm can answer with another call's. `Err` becomes
/// [`Answer::Failed`].
async fn respond<C, W, F>(
    writer: &mut W,
    call: C,
    handle: impl FnOnce(C) -> F,
) -> anyhow::Result<()>
where
    C: Call,
    W: tokio::io::AsyncWrite + Unpin,
    F: Future<Output = anyhow::Result<C::Reply>>,
{
    let reply = handle(call).await;
    write_frame(writer, &Answer::from(reply)).await
}

/// One call stream's call, from the client with the key `caller`, which
/// reached the host from `origin`.
async fn serve_call<W>(
    services: &Arc<Services>,
    iroh_auth: &rho_iroh_auth::IrohAuth,
    caller: iroh::EndpointId,
    origin: ClientOrigin,
    request: Request,
    writer: &mut W,
) -> anyhow::Result<()>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    match request {
        Request::GitTransportPolicy(call) => {
            respond(writer, call, |GitTransportPolicy { host }| async move {
                Ok(host == "github.com"
                    && services.platform_secrets.contains_nonempty("GITHUB_TOKEN"))
            })
            .await
        }
        Request::AllowMainPushes(call) => {
            respond(writer, call, |call| {
                allow_main_pushes(&services.main_pushes, origin, call)
            })
            .await
        }
        Request::RevokeMainPushes(call) => {
            respond(
                writer,
                call,
                |RevokeMainPushes { workset, repo }| async move {
                    Ok(services.main_pushes.revoke(workset, &repo).await)
                },
            )
            .await
        }
        Request::GuiTelemetryUpload(call) => {
            respond(writer, call, |GuiTelemetryUpload { snapshot }| {
                store_gui_telemetry(snapshot)
            })
            .await
        }
        Request::PlatformSecretsSet(call) => {
            respond(writer, call, |PlatformSecretsSet { secrets }| async move {
                install_platform_secrets(services, secrets)
            })
            .await
        }
        Request::Snapshot(call) => {
            respond(writer, call, |Snapshot| debug::host_snapshot(&services.db)).await
        }
        Request::ForgetSavepoints(call) => {
            respond(writer, call, |ForgetSavepoints| async {
                Ok(rho_agent::db::forget_savepoints(&services.db).await)
            })
            .await
        }
        Request::CompactDatabase(call) => {
            respond(
                writer,
                call,
                |_: rho_agent_hosts::protocol::CompactDatabase| async {
                    services.db.compact_online().await
                },
            )
            .await
        }
        Request::DebugReport(call) => {
            respond(writer, call, |report: DebugReport| {
                debug::host_report(&services.db, &services.claude, report)
            })
            .await
        }
        Request::IrohApprove(call) => {
            respond(writer, call, |IrohApprove { code }| async move {
                let auth = iroh_auth;
                let code = code
                    .parse::<rho_iroh_auth::EnrollmentCode>()
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
                let endpoint_id = auth
                    .approve_code(&code)
                    .await
                    .map_err(|_| anyhow::anyhow!("no pending enrollment has this code"))?;
                Ok(endpoint_text(endpoint_id))
            })
            .await
        }
        Request::IrohTrustInMemory(call) => {
            respond(
                writer,
                call,
                |IrohTrustInMemory { endpoint_id }| async move {
                    let auth = iroh_auth;
                    let endpoint_id = iroh_endpoint(&endpoint_id)?;
                    auth.trust_in_memory(endpoint_id).await;
                    Ok(())
                },
            )
            .await
        }
        Request::IrohPair(call) => {
            respond(writer, call, |IrohPair| async move {
                let auth = iroh_auth;
                let link = rho_iroh_auth::PairingLink {
                    endpoint_id: auth.server_endpoint_id(),
                    key: auth.mint_pairing_key().await,
                };
                Ok(link.to_string())
            })
            .await
        }
        Request::IrohRevoke(call) => {
            respond(writer, call, |IrohRevoke { endpoint_id }| async move {
                let auth = iroh_auth;
                let endpoint_id = iroh_endpoint(&endpoint_id)?;
                // Whatever the endpoint was approved as.
                let client = auth.revoke(endpoint_id).await;
                let host = rho_agent_types::EndpointId(*endpoint_id.as_bytes());
                let host = services.pool.gccp_revoke(host).await;
                anyhow::ensure!(client || host, "this iroh endpoint is not approved");
                Ok(endpoint_text(endpoint_id))
            })
            .await
        }
        Request::IrohDevices(call) => {
            respond(writer, call, |IrohDevices| async move {
                Ok(iroh_auth
                    .trusted_clients()
                    .await
                    .into_iter()
                    .map(|client| IrohDevice {
                        endpoint_id: endpoint_text(client.endpoint_id),
                        name: client.name,
                        trusted_at_unix_secs: client.trusted_at_unix_secs,
                        asking: client.endpoint_id == caller,
                    })
                    .collect())
            })
            .await
        }
        Request::NameDevice(call) => {
            respond(writer, call, |NameDevice { name }| async move {
                // A name is for telling devices apart in a list, no more.
                let name: String = name.trim().chars().take(64).collect();
                Ok(iroh_auth.name_client(caller, &name).await)
            })
            .await
        }
        Request::GccpList(call) => {
            respond(writer, call, |GccpList| async move {
                let pool = &services.pool;
                Ok(GccpState {
                    endpoint: pool.gccp_endpoint().map(|endpoint| endpoint.to_string()),
                    hosts: pool
                        .gccp_hosts()
                        .into_iter()
                        .map(|(endpoint, name)| GccpHost {
                            endpoint: endpoint.to_string(),
                            name,
                        })
                        .collect(),
                    contacts: pool
                        .gccp_contacts()
                        .into_iter()
                        .map(|contact| GccpContact {
                            agent: contact.agent.encoded(),
                            address: contact.peer.to_string(),
                            name: contact.name,
                        })
                        .collect(),
                })
            })
            .await
        }
        Request::GccpApprove(call) => {
            respond(writer, call, |GccpApprove { endpoint, name }| async move {
                services
                    .pool
                    .gccp_approve(gccp_endpoint(&endpoint)?, &name)
                    .await
            })
            .await
        }
        Request::GccpRemove(call) => {
            respond(writer, call, |GccpRemove { agent, address }| async move {
                let agent = rho_agent_types::AgentId::from_encoded(&agent)
                    .map_err(|_| anyhow::anyhow!("invalid agent id {agent:?}"))?;
                let address = address
                    .parse::<rho_agent_types::PeerAddress>()
                    .map_err(|error| anyhow::anyhow!("invalid GCCP address: {error}"))?;
                services.pool.gccp_remove(agent, &address).await
            })
            .await
        }
    }
}

/// A harness's endpoint id as the user gives it: the z-base-32 of an
/// address, and an id an iroh endpoint can have.
fn gccp_endpoint(text: &str) -> anyhow::Result<rho_agent_types::EndpointId> {
    let endpoint = iroh_endpoint(text)?;
    Ok(rho_agent_types::EndpointId(*endpoint.as_bytes()))
}

/// An iroh endpoint id as the user gives it, in the one text form rho uses
/// ([`rho_agent_types::EndpointId`]).
fn iroh_endpoint(text: &str) -> anyhow::Result<iroh::EndpointId> {
    let endpoint: rho_agent_types::EndpointId = text
        .parse()
        .map_err(|error| anyhow::anyhow!("invalid iroh endpoint id: {error}"))?;
    iroh::EndpointId::from_bytes(&endpoint.0)
        .with_context(|| format!("invalid iroh endpoint id: {text} is no public key"))
}

fn endpoint_text(endpoint: iroh::EndpointId) -> String {
    rho_agent_types::EndpointId(*endpoint.as_bytes()).to_string()
}

fn install_platform_secrets(
    services: &Services,
    secrets: Vec<(String, String)>,
) -> anyhow::Result<PlatformStatus> {
    let wants_octo = secrets.iter().any(|(key, _)| key == "GITHUB_TOKEN");
    let (running, detail) = match services.platform_secrets.install_merge(secrets) {
        Ok((store, stashed)) => {
            let persistence = if stashed {
                " and stashed in the systemd fd store"
            } else {
                " (no systemd notify socket: they will not survive an agent host restart)"
            };
            if wants_octo && store.read()?.contains_key("GITHUB_TOKEN") {
                (true, format!("GitHub secrets installed{persistence}"))
            } else {
                (true, format!("platform secrets installed{persistence}"))
            }
        }
        Err(error) => (false, format!("{error:#}")),
    };
    Ok(PlatformStatus { running, detail })
}

async fn store_gui_telemetry(snapshot: Vec<u8>) -> anyhow::Result<String> {
    anyhow::ensure!(
        snapshot.len() <= rho_agent_hosts::protocol::MAX_GUI_TELEMETRY_BYTES,
        "GUI telemetry snapshot is too large ({} bytes; limit is {} bytes)",
        snapshot.len(),
        rho_agent_hosts::protocol::MAX_GUI_TELEMETRY_BYTES
    );
    let path = tokio::task::spawn_blocking(move || {
        let state = dirs::state_dir().context("state directory not available")?;
        persist_gui_telemetry(&state.join("rho"), &snapshot)
    })
    .await
    .context("GUI telemetry storage task failed")?
    .context("failed to store GUI telemetry")?;
    Ok(path.display().to_string())
}

fn persist_gui_telemetry(state_root: &std::path::Path, snapshot: &[u8]) -> anyhow::Result<PathBuf> {
    use std::io::Write as _;

    anyhow::ensure!(
        snapshot.len() <= rho_agent_hosts::protocol::MAX_GUI_TELEMETRY_BYTES,
        "GUI telemetry snapshot exceeds the {} byte limit",
        rho_agent_hosts::protocol::MAX_GUI_TELEMETRY_BYTES
    );
    let directory = state_root.join("gui-telemetry");
    std::fs::create_dir_all(&directory)
        .with_context(|| format!("create {}", directory.display()))?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for suffix in 0_u16..=u16::MAX {
        let path = directory.join(format!("gui-telemetry-{timestamp}-{suffix}.json"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                file.write_all(snapshot)
                    .with_context(|| format!("write {}", path.display()))?;
                file.sync_all()
                    .with_context(|| format!("sync {}", path.display()))?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).with_context(|| format!("create {}", path.display())),
        }
    }
    anyhow::bail!("could not allocate a unique GUI telemetry filename")
}

#[cfg(test)]
mod tests {
    use super::persist_gui_telemetry;

    #[test]
    fn gui_telemetry_storage_is_private_unique_and_bounded() {
        let temp = tempfile::tempdir().unwrap();
        let first = persist_gui_telemetry(temp.path(), b"one").unwrap();
        let second = persist_gui_telemetry(temp.path(), b"two").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(first.as_path()).unwrap(), b"one");
        assert_eq!(std::fs::read(second.as_path()).unwrap(), b"two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(first).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(
            persist_gui_telemetry(
                temp.path(),
                &vec![0; rho_agent_hosts::protocol::MAX_GUI_TELEMETRY_BYTES + 1]
            )
            .unwrap_err()
            .to_string()
            .contains("exceeds")
        );
    }
}

#[cfg(test)]
mod main_push_tests {
    use rho_agent_hosts::protocol::{AllowMainPushes, MainPushes as Heard, Repo};
    use rho_agent_types::UnixMs;
    use rho_rpc::ClientOrigin;
    use rho_rpc::protocol::read_frame;

    use super::{allow_main_pushes, serve_main_pushes};
    use crate::main_pushes::MainPushes;

    fn grant() -> AllowMainPushes {
        AllowMainPushes {
            workset: "0a1b2c3d4e5f".parse().unwrap(),
            repo: Repo::parse("acme/rho").unwrap(),
            until: UnixMs(UnixMs::now().0 + 3_600_000),
        }
    }

    /// A grant from this machine, where an agent's own tools connect, mints
    /// nothing; a window over the network grants it.
    #[tokio::test]
    async fn a_lease_cannot_come_from_this_machine() {
        let pushes = MainPushes::new(rho_db::RhoDb::in_memory());
        let refused = allow_main_pushes(&pushes, ClientOrigin::ThisMachine, grant())
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("never from this machine"),
            "{refused}"
        );
        assert!(pushes.heard(UnixMs::now()).repos.is_empty());
        allow_main_pushes(&pushes, ClientOrigin::Network, grant())
            .await
            .unwrap();
        assert!(pushes.heard(UnixMs::now()).repos[0].lease_until.is_some());
    }

    /// A window hears what the host knows at once, and again when a lease
    /// is revoked.
    #[tokio::test]
    async fn a_window_hears_each_change() {
        let pushes = std::sync::Arc::new(MainPushes::new(rho_db::RhoDb::in_memory()));
        let grant = grant();
        pushes
            .allow(grant.workset, grant.repo.clone(), grant.until)
            .await;
        let (mut window, host) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(host);
        let serving = {
            let pushes = pushes.clone();
            tokio::spawn(async move { serve_main_pushes(&pushes, reader, writer).await })
        };
        let first: Heard = read_frame(&mut window).await.unwrap();
        assert_eq!(first.repos[0].lease_until, Some(grant.until));
        assert!(pushes.revoke(grant.workset, &grant.repo).await);
        let second: Heard = read_frame(&mut window).await.unwrap();
        assert_eq!(second.repos[0].lease_until, None);
        drop(window);
        serving.await.unwrap().unwrap();
    }
}
