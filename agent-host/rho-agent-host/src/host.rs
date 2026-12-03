//! The machine part of the agent host, [`rho_rpc::protocol::Protocol::Host`]:
//! main-push leases and administration.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use rho_agent::store::StoreRead as _;
use rho_agent_hosts::protocol::{
    AllowMainPushes, AskedIn, DebugReport, ForgetSavepoints, GccpApprove, GccpContact, GccpHost,
    GccpList, GccpRemove, GccpState, GitTransportPolicy, GuiTelemetryUpload, IrohApprove,
    IrohDevice, IrohDevices, IrohPair, IrohRevoke, IrohTrustInMemory, NameDevice, Open,
    PlatformSecretsSet, PlatformStatus, ReadAgentImage, Repo, Request, RevokeMainPushes, Snapshot,
};
use rho_agent_types::UnixMs;
use rho_rpc::ClientOrigin;
use rho_rpc::protocol::{Answer, Call, write_frame};

use crate::main_pushes::MainPushes;
use crate::{Services, debug};

/// Serves one host stream, whichever kind its opening frame asked for.
pub(crate) async fn serve<R, W>(
    services: Arc<Services>,
    iroh_auth: rho_iroh_auth::IrohAuth,
    routing_id: iroh::RelayId,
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
            serve_call(
                &services,
                &iroh_auth,
                routing_id,
                caller,
                origin,
                request,
                &mut writer,
            )
            .await
        }
    }
}

/// A window hearing what the host knows of main pushes: all of it now, and
/// again on each change and when a refusal lapses, until it closes the
/// stream.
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
        let now = UnixMs::now();
        let heard = main_pushes.heard(now);
        write_frame(&mut writer, &heard).await?;
        let lapse = main_pushes
            .next_lapse(now)
            .map(|at| tokio::time::Instant::now() + std::time::Duration::from_millis(at.0 - now.0));
        tokio::select! {
            closed = rho_rpc::protocol::read_frame_optional::<_, ()>(&mut reader) => {
                return closed.map(|_| ());
            }
            changed = changed.changed() => changed?,
            () = async {
                match lapse {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {}
        }
    }
}

/// Grants a lease, from a window: a client that reached the host over the
/// network, or one the user paired for good. An agent's tools reach the
/// host over this machine's IPC socket with a key it trusts for that
/// connection alone, and an agent must never mint or extend its own lease
/// (`specs/SPEC-main-push-leases.md`). The lease lasts as long as the user
/// said from now on the host's clock. The workset hears of the grant in the
/// thread it was asked in, which it settles as a reply does, else in the
/// thread of the agent the grant answers, if one waits. Where it is said is
/// settled first: a grant its thread cannot take is refused, not made.
async fn allow_main_pushes(
    services: &Services,
    iroh_auth: &rho_iroh_auth::IrohAuth,
    caller: iroh::EndpointId,
    origin: ClientOrigin,
    AllowMainPushes {
        workset,
        repo,
        lasts_ms,
        asked,
    }: AllowMainPushes,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        may_grant(iroh_auth, caller, origin).await,
        "{UNPAIRED_WINDOW}"
    );
    let now = UnixMs::now();
    let note = grant_note(services, workset, &repo, asked, now)?;
    let until = UnixMs(now.0.saturating_add(lasts_ms));
    services
        .main_pushes
        .allow(workset, repo.clone(), until, now)
        .await;
    let Some((thread, settles)) = note else {
        // No agent of the workset is in a thread: no one to tell.
        return Ok(());
    };
    let text = format!(
        "ship-it: main pushes allowed on {repo} for {}",
        lasting(UnixMs(lasts_ms))
    );
    services
        .pool
        .post_user(
            uuid::Uuid::new_v4().as_u64_pair().0,
            thread,
            settles,
            Vec::new(),
            vec![rho_agent_types::ContentPart::Text { text }],
        )
        .await
        .with_context(|| {
            format!("main pushes on {repo} are allowed, but its thread did not hear it")
        })?;
    Ok(())
}

/// Where a grant to `workset` on `repo` is said, and the card it settles
/// ([`note_thread`]).
fn grant_note(
    services: &Services,
    workset: rho_agent_types::WorksetId,
    repo: &Repo,
    asked: Option<AskedIn>,
    now: UnixMs,
) -> anyhow::Result<Option<Note>> {
    let agents = services
        .db
        .read()
        .workset(workset)
        .map(|head| head.agents)
        .unwrap_or_default();
    note_thread(
        asked,
        services.main_pushes.refused(workset, repo, now),
        &agents,
        |thread| services.pool.readers(thread),
        |agent| services.pool.thread_of_agent(agent),
    )
}

/// A grant's note: the thread it is said in, and the card it settles.
type Note = (
    rho_agent_types::MessageId,
    Option<rho_agent_types::MessageVersion>,
);

/// Where a grant to a workset with `agents` is said: the thread it was
/// `asked` in, which must be one of them reads, else the thread of the
/// agent a refusal left `waiting`, else of the first of `agents` whose
/// thread one of them reads; none when none is in a thread.
fn note_thread(
    asked: Option<AskedIn>,
    waiting: Option<rho_agent_types::AgentId>,
    agents: &[rho_agent_types::AgentId],
    readers: impl Fn(rho_agent_types::MessageId) -> Vec<rho_agent_types::AgentId>,
    thread_of: impl Fn(rho_agent_types::AgentId) -> Option<rho_agent_types::MessageId>,
) -> anyhow::Result<Option<Note>> {
    let reads = |thread| readers(thread).iter().any(|agent| agents.contains(agent));
    if let Some(AskedIn { thread, settles }) = asked {
        anyhow::ensure!(
            reads(thread),
            "no agent of that workset reads this thread now"
        );
        return Ok(Some((thread, settles)));
    }
    Ok(waiting
        .into_iter()
        .chain(agents.iter().copied())
        .filter_map(thread_of)
        .find(|thread| reads(*thread))
        .map(|thread| (thread, None)))
}

/// Why a grant from a client this host does not take one from fails, and
/// what makes it take one.
const UNPAIRED_WINDOW: &str = "pair this window with this host first: run `rho` on the \
                               host's machine and open the rho:// link it prints";

/// Whether the client with key `caller`, which came from `origin`, is a
/// window that may grant a lease: one over the network, or one the user
/// paired for good, on this machine too. A key trusted only because it
/// came over this machine's IPC socket is anyone's here, an agent's tools'
/// as well.
async fn may_grant(
    iroh_auth: &rho_iroh_auth::IrohAuth,
    caller: iroh::EndpointId,
    origin: ClientOrigin,
) -> bool {
    origin == ClientOrigin::Network
        || iroh_auth
            .trusted_clients()
            .await
            .iter()
            .any(|client| client.endpoint_id == caller)
}

/// A lease's length as the user says one: `30m`, `2h`, `2d`, to the
/// nearest minute.
fn lasting(length: UnixMs) -> String {
    const DAY: u64 = 24 * 60;
    let minutes = (length.0 + 30_000) / 60_000;
    match minutes {
        _ if minutes >= DAY && minutes % DAY == 0 => format!("{}d", minutes / DAY),
        _ if minutes >= 60 && minutes % 60 == 0 => format!("{}h", minutes / 60),
        _ => format!("{minutes}m"),
    }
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
    routing_id: iroh::RelayId,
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
                allow_main_pushes(services, iroh_auth, caller, origin, call)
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
                Ok(endpoint_id.to_z32())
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
                    routing_id: Some(routing_id),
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
                Ok(endpoint_id.to_z32())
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
                        endpoint_id: client.endpoint_id.to_z32(),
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
                    endpoint: pool
                        .gccp_endpoint()
                        .map(|ep| format!("{ep}.{}", routing_id.to_z32())),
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
                let (endpoint_id, peer_routing) = gccp_peer(&endpoint)?;
                services.pool.gccp_approve(endpoint_id, &name).await?;
                if let Some(peer_routing) = peer_routing {
                    let mut write = services.db.write().await;
                    rho_iroh_auth::gccp_hosts::set_route(
                        &mut write,
                        &endpoint_id.0,
                        peer_routing.as_bytes(),
                    );
                    write.commit();
                }
                Ok(())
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
        Request::ReadAgentImage(call) => {
            respond(writer, call, |ReadAgentImage { agent, path }| async move {
                // A tool on this machine is anyone's here: it reads no file
                // through the host that its agent could not.
                anyhow::ensure!(
                    may_grant(iroh_auth, caller, origin).await,
                    "a window reads an agent's images and fonts; this connection is no window's"
                );
                services.view_of(agent).await?.read_shown(&path).await
            })
            .await
        }
    }
}

/// A GCCP harness address: `<mldsa-endpoint-id>[.<ed25519-route-id>]`, where
/// the ML-DSA-65 endpoint ID is primary and the optional relay routing ID is
/// used only for n0 public relay / `dns.iroh.link` discovery.
fn gccp_peer(text: &str) -> anyhow::Result<(rho_agent_types::EndpointId, Option<iroh::RelayId>)> {
    let (ep_text, route_text) = match text.split_once('.') {
        Some((ep, route)) => (ep, Some(route)),
        None => (text, None),
    };
    let endpoint = iroh_endpoint(ep_text)?;
    let route = route_text
        .map(|s| {
            iroh::RelayId::from_z32(s)
                .map_err(|error| anyhow::anyhow!("invalid relay routing id: {error}"))
        })
        .transpose()?;
    Ok((rho_agent_types::EndpointId(*endpoint.as_bytes()), route))
}

/// An iroh post-quantum ML-DSA-65 endpoint id as the user gives it, in the one
/// text form rho uses ([`rho_agent_types::EndpointId`]).
fn iroh_endpoint(text: &str) -> anyhow::Result<iroh::EndpointId> {
    let endpoint: rho_agent_types::EndpointId = text
        .parse()
        .map_err(|error| anyhow::anyhow!("invalid iroh endpoint id: {error}"))?;
    Ok(iroh::EndpointId::from_bytes(&endpoint.0))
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
    use rho_agent_hosts::protocol::{MainPushes as Heard, Repo};
    use rho_agent_types::UnixMs;
    use rho_rpc::ClientOrigin;
    use rho_rpc::protocol::read_frame;

    use super::{lasting, may_grant, serve_main_pushes};
    use crate::main_pushes::MainPushes;

    /// A client of this machine trusted for its connection alone, as an
    /// agent's tools are, grants nothing; a window over the network does.
    #[tokio::test]
    async fn a_lease_cannot_come_from_a_tool_on_this_machine() {
        let auth = rho_iroh_auth::IrohAuth::new(
            rho_db::RhoDb::in_memory(),
            iroh::SecretKey::generate().public(),
        );
        let tool = iroh::SecretKey::generate().public();
        auth.trust_in_memory(tool).await;
        assert!(!may_grant(&auth, tool, ClientOrigin::ThisMachine).await);
        assert!(may_grant(&auth, tool, ClientOrigin::Network).await);
    }

    /// A grant is said where it was asked, settling the card seen there,
    /// when the workset's agents read that thread, refused or not yet, and
    /// is refused when they do not; asked from elsewhere, it is said where
    /// the refused agent works now, not where it began.
    #[test]
    fn a_grant_is_said_in_the_thread_it_was_asked_in() {
        use rho_agent_hosts::protocol::AskedIn;
        use rho_agent_types::{AgentId, AgentIdDomain, ChatSeq, MessageId, MessageVersion};

        use super::note_thread;
        let agent = |n| AgentId::from_counter(n, &AgentIdDomain(7)).unwrap();
        let thread = |n| MessageId(ChatSeq(n));
        let (lead, refused, stranger) = (agent(1), agent(2), agent(3));
        // The lead reads 10, the refused agent 20 now (it began in 10), and
        // a stranger 30.
        let readers = |at: MessageId| match at.0.0 {
            10 => vec![lead, refused],
            20 => vec![refused],
            30 => vec![stranger],
            _ => Vec::new(),
        };
        let thread_of = |of: AgentId| match of {
            _ if of == lead => Some(thread(10)),
            _ if of == refused => Some(thread(20)),
            _ => Some(thread(30)),
        };
        let agents = [lead, refused];
        let settles = Some(MessageVersion {
            message: thread(25),
            version: ChatSeq(26),
        });
        let asked = |at| {
            Some(AskedIn {
                thread: thread(at),
                settles,
            })
        };
        assert_eq!(
            note_thread(asked(20), Some(refused), &agents, readers, thread_of).unwrap(),
            Some((thread(20), settles))
        );
        assert!(note_thread(asked(30), Some(refused), &agents, readers, thread_of).is_err());
        // Granted up front, before any push was refused: said and settled
        // where it was asked, not in the lead's thread.
        assert_eq!(
            note_thread(asked(20), None, &agents, readers, thread_of).unwrap(),
            Some((thread(20), settles))
        );
        assert_eq!(
            note_thread(None, Some(refused), &agents, readers, thread_of).unwrap(),
            Some((thread(20), None))
        );
        assert_eq!(
            note_thread(None, None, &agents, readers, thread_of).unwrap(),
            Some((thread(10), None))
        );
        assert_eq!(
            note_thread(None, None, &[], readers, thread_of).unwrap(),
            None
        );
    }

    /// The grant's word in the thread says the length the user picked,
    /// though the call took a moment to arrive.
    #[test]
    fn a_lease_reads_as_the_user_said_it() {
        let minute = 60_000;
        assert_eq!(lasting(UnixMs(30 * minute - 900)), "30m");
        assert_eq!(lasting(UnixMs(90 * minute)), "90m");
        assert_eq!(lasting(UnixMs(120 * minute - 2_000)), "2h");
        assert_eq!(lasting(UnixMs(2 * 24 * 60 * minute)), "2d");
    }

    /// A window hears what the host knows at once, and again when a lease
    /// is revoked.
    #[tokio::test]
    async fn a_window_hears_each_change() {
        let pushes = std::sync::Arc::new(MainPushes::new(rho_db::RhoDb::in_memory()));
        let workset = "0a1b2c3d4e5f".parse().unwrap();
        let repo = Repo::parse("acme/rho").unwrap();
        let until = UnixMs(UnixMs::now().0 + 3_600_000);
        pushes
            .allow(workset, repo.clone(), until, UnixMs::now())
            .await;
        let (mut window, host) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(host);
        let serving = {
            let pushes = pushes.clone();
            tokio::spawn(async move { serve_main_pushes(&pushes, reader, writer).await })
        };
        let first: Heard = read_frame(&mut window).await.unwrap();
        assert_eq!(first.repos[0].lease_until, Some(until));
        assert!(pushes.revoke(workset, &repo).await);
        let second: Heard = read_frame(&mut window).await.unwrap();
        assert_eq!(second.repos[0].lease_until, None);
        drop(window);
        serving.await.unwrap().unwrap();
    }
}
