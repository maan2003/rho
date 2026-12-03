//! Compressed typed streams over iroh, Rho's one transport.
//!
//! Every application direction is one long-lived zstd frame. Senax messages
//! retain their bounded length prefix inside that compressed byte stream, so
//! callers can switch to raw bytes after a typed handshake without changing
//! compression layers.
//!
//! A peer on the same machine reaches the host over the IPC transport
//! (`iroh-ipc-transport`): a Unix datagram socket as a native iroh path,
//! found through the host's runtime directory ([`protocol::RuntimePaths`]).
//! A connection that arrives on it is trusted as the user's own; every
//! other one goes through the pairing exchange.
//!
//! [`protocol`] is what goes on those streams between a client and an agent
//! host.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use anyhow::{Context as _, bail};
use async_compression::codecs::zstd::params::{CParameter, DParameter};
use async_compression::core::Level;
use async_compression::tokio::bufread::ZstdDecoder;
use async_compression::tokio::write::ZstdEncoder;
use futures::{SinkExt as _, StreamExt as _};
use senax_encoder::{Packer, Unpacker};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader};

pub mod protocol;

#[cfg(feature = "native-client")]
pub use iroh_ipc_transport::OwnerWatch;

/// Zstd's maximum history window in each direction (128 KiB).
///
/// Setting both sides prevents an untrusted compressed header from requesting
/// an attacker-selected decoder allocation while retaining useful history
/// across ordinary UI frames.
pub const ZSTD_WINDOW_LOG: u32 = 17;
/// Fast, general-purpose compression for latency-sensitive application data.
pub const ZSTD_LEVEL: i32 = 3;
const PREFACE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const AUTH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
#[cfg(feature = "server")]
const IROH_SERVER_SECRET: redb::TableDefinition<(), &[u8; 32]> =
    redb::TableDefinition::new("rho_agent_host_iroh_secret_v1");
#[cfg(feature = "server")]
const IROH_SERVER_PQ_SECRET: redb::TableDefinition<(), &[u8; 32]> =
    redb::TableDefinition::new("rho_agent_host_pq_secret_v1");

/// The routing locator and post-quantum ML-DSA-65 TLS identity of a local
/// agent host, as written to its runtime directory's `endpoint` file.
#[cfg(feature = "native-client")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalHost {
    pub routing: iroh::EndpointId,
    pub pq_id: iroh::tls::PqIdentityId,
}

/// Binds the native GUI's process-ephemeral iroh identity with Rho's standard
/// incoming agent-stream credit, post-quantum ML-DSA-65 + `X25519MLKEM768` TLS,
/// and qlog policy.
#[cfg(feature = "native-client")]
pub async fn bind_ephemeral_iroh_client() -> anyhow::Result<iroh::Endpoint> {
    bind_iroh_client(
        iroh::SecretKey::generate(),
        iroh::tls::PqSecretKey::generate(),
    )
    .await
}

/// Binds a client endpoint with a caller-owned, stable Ed25519 routing key and
/// ML-DSA-65 TLS identity key. On a machine with a runtime directory it has the
/// IPC transport too, so a host here is a socket away ([`connect_host`]).
#[cfg(feature = "native-client")]
pub async fn bind_iroh_client(
    secret: iroh::SecretKey,
    pq_secret: iroh::tls::PqSecretKey,
) -> anyhow::Result<iroh::Endpoint> {
    install_crypto_provider()?;
    let mut builder = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .secret_key(secret.clone())
        .pq_identity_key(pq_secret)
        .transport_config(
            iroh::endpoint::QuicTransportConfig::builder()
                .max_concurrent_uni_streams(1024u32.into())
                .qlog_from_env("rho-gui")
                .build(),
        );
    if let Some(directory) = client_ipc_dir() {
        let transport = ipc_transport(directory, secret.public()).await?;
        builder = builder
            .add_custom_transport(std::sync::Arc::new(transport))
            .path_selector(std::sync::Arc::new(iroh_ipc_transport::PreferIpcTransport));
    }
    builder.bind().await.context("bind iroh client endpoint")
}

/// Where this machine's clients keep their IPC sockets: beside the host's
/// runtime directory, since the host sweeps only its own. `None` where the
/// machine has no runtime directory; such a client reaches a host here
/// over loopback like any other address.
#[cfg(feature = "native-client")]
fn client_ipc_dir() -> Option<std::path::PathBuf> {
    Some(dirs::runtime_dir()?.join("rho-client").join("ipc"))
}

/// Binds an IPC socket for `id` in `directory`, first clearing what peers
/// that died left there.
#[cfg(any(feature = "server", feature = "native-client"))]
async fn ipc_transport(
    directory: std::path::PathBuf,
    id: iroh::EndpointId,
) -> anyhow::Result<iroh_ipc_transport::IpcTransport> {
    let discovery = iroh_ipc_transport::LocalDiscovery::new(&directory);
    discovery
        .sweep()
        .await
        .with_context(|| format!("sweep IPC records in {}", directory.display()))?;
    iroh_ipc_transport::IpcTransport::prepare(discovery, id)
        .await
        .with_context(|| format!("bind IPC socket in {}", directory.display()))
}

/// The routing locator and ML-DSA-65 identity of the host whose runtime
/// directory this is, as it wrote them when it last bound. An error when no
/// host has run there.
#[cfg(feature = "native-client")]
pub fn local_host(paths: &protocol::RuntimePaths) -> anyhow::Result<LocalHost> {
    let file = paths.endpoint_file();
    let text = std::fs::read_to_string(&file)
        .with_context(|| format!("no agent host has run in {}", paths.directory().display()))?;
    let mut parts = text.split_whitespace();
    let routing = parts
        .next()
        .context("empty endpoint file")
        .and_then(|s| {
            iroh::EndpointId::from_z32(s)
                .with_context(|| format!("{} does not hold a valid routing id", file.display()))
        })?;
    let pq_id = parts
        .next()
        .with_context(|| {
            format!(
                "{} has no post-quantum identity (restart the local agent host)",
                file.display()
            )
        })
        .and_then(|s| {
            iroh::tls::PqIdentityId::from_z32(s)
                .with_context(|| format!("{} does not hold a valid pq identity", file.display()))
        })?;
    Ok(LocalHost { routing, pq_id })
}

/// The process the local host `host` runs as now, to learn when it has
/// gone. A killed host sends no close over its IPC socket, and one started
/// again in its place answers what was sent to the old one with silence,
/// so the connection alone would not end before its idle timeout.
#[cfg(feature = "native-client")]
pub async fn watch_local_host(
    paths: &protocol::RuntimePaths,
    host: iroh::EndpointId,
) -> anyhow::Result<OwnerWatch> {
    iroh_ipc_transport::LocalDiscovery::new(paths.ipc_dir())
        .watch(host)
        .await
        .context("look the local agent host up")?
        .with_context(|| format!("no agent host runs in {}", paths.directory().display()))
}

/// Connects to a host on the application ALPN. Through `local`, the host
/// must be up on this machine: the connection goes over its IPC socket and
/// nothing else, so the host trusts it as the user's own. Without it the
/// host is dialed wherever it is, which is still the IPC socket when the
/// host is in this machine's default runtime directory.
#[cfg(feature = "native-client")]
pub async fn connect_host(
    endpoint: &iroh::Endpoint,
    host: iroh::EndpointId,
    host_pq_id: iroh::tls::PqIdentityId,
    alpn: &[u8],
    local: Option<&protocol::RuntimePaths>,
) -> anyhow::Result<iroh::endpoint::Connection> {
    let target = match local {
        Some(paths) => {
            let discovery = iroh_ipc_transport::LocalDiscovery::new(paths.ipc_dir());
            let addr = discovery
                .resolve(host)
                .await
                .context("look the local agent host up")?
                .with_context(|| {
                    format!("no agent host runs in {}", paths.directory().display())
                })?;
            iroh::EndpointAddr::from_parts(host, [addr])
        }
        None => match protocol::RuntimePaths::from_env() {
            Ok(paths) => iroh_ipc_transport::LocalDiscovery::new(paths.ipc_dir())
                .resolve_target(iroh::EndpointAddr::new(host))
                .await
                .context("look the agent host up on this machine")?,
            Err(_) => iroh::EndpointAddr::new(host),
        },
    };
    connect_on_epoch(endpoint, target, host_pq_id, alpn).await
}

/// Dials `target` on `alpn`, offering the epochs near it too, so a host
/// that speaks another still finishes the handshake and says which: a
/// [`WireMismatch`].
#[cfg(feature = "native-client")]
async fn connect_on_epoch(
    endpoint: &iroh::Endpoint,
    target: iroh::EndpointAddr,
    host_pq_id: iroh::tls::PqIdentityId,
    alpn: &[u8],
) -> anyhow::Result<iroh::endpoint::Connection> {
    let connection = endpoint
        .connect_with_opts(
            target,
            alpn,
            iroh::endpoint::ConnectOptions::new()
                .with_expected_pq_id(host_pq_id)
                .with_additional_alpns(other_epochs(alpn)),
        )
        .await
        .context("connect to agent host over iroh")?
        .await
        .context("connect to agent host over iroh")?;
    if connection.alpn() != alpn {
        let host = String::from_utf8_lossy(connection.alpn()).into_owned();
        connection.close(0u32.into(), b"another wire epoch");
        return Err(WireMismatch {
            host,
            ours: String::from_utf8_lossy(alpn).into_owned(),
        }
        .into());
    }
    Ok(connection)
}

/// The host finished the handshake on another wire epoch than this build
/// speaks (`rho/ui/72` against `rho/ui/73`): nothing more can pass until one
/// of the two is updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireMismatch {
    /// The epoch the host speaks, as its ALPN.
    pub host: String,
    pub ours: String,
}

impl std::fmt::Display for WireMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the host speaks {}, this build {}", self.host, self.ours)
    }
}

impl std::error::Error for WireMismatch {}

/// How many epochs either side of its own a client offers, to learn which
/// one a host it cannot talk to speaks.
#[cfg(feature = "native-client")]
const EPOCHS_OFFERED: u32 = 24;

/// The epochs near `alpn`'s, `rho/ui/49` to `rho/ui/97` but `rho/ui/73`,
/// for an ALPN that ends in its epoch; nothing for one that does not.
#[cfg(feature = "native-client")]
fn other_epochs(alpn: &[u8]) -> Vec<Vec<u8>> {
    let Some(text) = std::str::from_utf8(alpn).ok() else {
        return Vec::new();
    };
    let Some((prefix, epoch)) = text.rsplit_once('/') else {
        return Vec::new();
    };
    let Ok(epoch) = epoch.parse::<u32>() else {
        return Vec::new();
    };
    (epoch.saturating_sub(EPOCHS_OFFERED)..=epoch + EPOCHS_OFFERED)
        .filter(|other| *other != epoch)
        .map(|other| format!("{prefix}/{other}").into_bytes())
        .collect()
}

/// Performs the mandatory raw, bounded authentication exchange before any
/// compressed application stream can be opened.
pub async fn authenticate_iroh_client(
    connection: &iroh::endpoint::Connection,
    client_pq_id: iroh::tls::PqIdentityId,
    pairing: Option<&rho_iroh_auth::PairingKey>,
) -> anyhow::Result<rho_iroh_auth::ClientAuthResult> {
    tokio::time::timeout(
        AUTH_TIMEOUT,
        rho_iroh_auth::authenticate_client(connection, client_pq_id, pairing),
    )
    .await
    .map_err(|_| anyhow::anyhow!("iroh authentication timed out"))?
}

/// Performs the server side of the mandatory raw authentication exchange.
/// Callers may accept compressed application streams only after `Approved`.
#[cfg(feature = "server")]
async fn authenticate_iroh_server(
    auth: &rho_iroh_auth::IrohAuth,
    connection: &iroh::endpoint::Connection,
    preapproved: Option<rho_iroh_auth::PreapprovedEndpoint>,
) -> anyhow::Result<rho_iroh_auth::ServerAuthDecision> {
    rho_iroh_auth::authenticate_server_connection(auth, connection, preapproved).await
}

/// A connection from an endpoint the user approved, as what the user
/// approved it for. The two never mix: a client that speaks GCCP and a GCCP
/// host that speaks the application protocol are both turned away.
#[cfg(feature = "server")]
pub enum Accepted {
    /// On the application ALPN, from an endpoint that completed the auth
    /// exchange with an identity approved as a client.
    Client(iroh::endpoint::Connection, ClientOrigin),
    /// On the GCCP ALPN, from an endpoint approved as a GCCP host
    /// ([`rho_iroh_auth::gccp_hosts`]). It must never reach the application
    /// protocol.
    GccpHost(iroh::endpoint::Connection),
}

/// Where an approved client reached the host from.
#[cfg(feature = "server")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientOrigin {
    /// Over the IPC socket: a process of the user's on this machine, which
    /// is where an agent's own tools connect from.
    ThisMachine,
    /// Over the network, as an identity the user approved.
    Network,
}

/// Accepts iroh connections and exposes only those of endpoints the user
/// approved ([`Accepted`]): on the application ALPN peers that completed the
/// explicit auth exchange with an approved client identity, and on the GCCP
/// ALPN approved GCCP hosts, which need no exchange because the handshake
/// proves the endpoint id that was approved.
///
/// Trusted reconnects bypass the enrollment semaphore. Unknown peers share a
/// bounded admission pool and cannot invoke compressed application parsing.
#[cfg(feature = "server")]
pub struct AuthenticatedIrohListener {
    endpoint: iroh::Endpoint,
    /// The socket local peers reach the endpoint on; closed after it.
    ipc: Option<iroh_ipc_transport::IpcTransport>,
    /// The application ALPN: the other one the endpoint serves is GCCP's.
    alpn: Vec<u8>,
    auth: rho_iroh_auth::IrohAuth,
    enrollments: std::sync::Arc<tokio::sync::Semaphore>,
    attempts: tokio::task::JoinSet<anyhow::Result<Option<Accepted>>>,
    accepting: bool,
    approved_bi_streams: u32,
}

#[cfg(feature = "server")]
impl AuthenticatedIrohListener {
    /// Loads the persistent endpoint identity, configures the transport, and
    /// binds an authenticated listener for the supplied application ALPN,
    /// and for `gccp_alpn`. Local peers find it through `paths`: its IPC
    /// socket is in there, and its id is written to the endpoint file.
    pub async fn bind(
        db: rho_db::RhoDb,
        alpn: impl Into<Vec<u8>>,
        gccp_alpn: impl Into<Vec<u8>>,
        paths: &protocol::RuntimePaths,
    ) -> anyhow::Result<(Self, rho_iroh_auth::IrohAuth)> {
        let alpn = alpn.into();
        install_crypto_provider()?;
        let secret = load_or_create_server_secret(&db).await?;
        let pq_secret = load_or_create_server_pq_secret(&db).await?;
        let pq_id = pq_secret.id();
        let auth = rho_iroh_auth::IrohAuth::new(db, secret.public(), pq_id);
        let ipc = ipc_transport(paths.ipc_dir(), secret.public()).await?;
        let mut transport = iroh::endpoint::QuicTransportConfig::builder()
            .max_concurrent_bidi_streams(16u8.into())
            .qlog_from_env("rho-agent-host");
        if env_flag("RHO_IROH_BBR3") {
            transport = transport.congestion_controller_factory(std::sync::Arc::new(
                noq_proto::congestion::Bbr3Config::default(),
            ));
        }
        let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
            .keylog(std::env::var_os("SSLKEYLOGFILE").is_some())
            .secret_key(secret)
            .pq_identity_key(pq_secret)
            .transport_config(transport.build())
            .alpns(vec![alpn.clone(), gccp_alpn.into()])
            .add_custom_transport(std::sync::Arc::new(ipc.clone()))
            .path_selector(std::sync::Arc::new(iroh_ipc_transport::PreferIpcTransport))
            .bind()
            .await
            .context("bind authenticated iroh endpoint")?;
        let file = paths.endpoint_file();
        tokio::fs::write(&file, format!("{} {}\n", endpoint.id().to_z32(), pq_id))
            .await
            .with_context(|| format!("write {}", file.display()))?;
        let mut listener = Self::new(endpoint, alpn, auth.clone(), 1024)?;
        listener.ipc = Some(ipc);
        Ok((listener, auth))
    }

    fn new(
        endpoint: iroh::Endpoint,
        alpn: Vec<u8>,
        auth: rho_iroh_auth::IrohAuth,
        approved_bi_streams: u32,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            endpoint.id() == auth.server_endpoint_id(),
            "iroh endpoint identity does not match authentication identity"
        );
        anyhow::ensure!(
            endpoint.pq_id() == Some(auth.server_pq_id()),
            "iroh post-quantum identity does not match authentication identity"
        );
        anyhow::ensure!(
            approved_bi_streams > 0,
            "approved stream credit must be nonzero"
        );
        Ok(Self {
            endpoint,
            ipc: None,
            alpn,
            auth,
            enrollments: std::sync::Arc::new(tokio::sync::Semaphore::new(64)),
            attempts: tokio::task::JoinSet::new(),
            accepting: true,
            approved_bi_streams,
        })
    }

    pub fn endpoint_id(&self) -> iroh::EndpointId {
        self.endpoint.id()
    }

    /// The host's post-quantum ML-DSA-65 TLS identity id.
    pub fn pq_id(&self) -> iroh::tls::PqIdentityId {
        self.auth.server_pq_id()
    }

    /// The endpoint itself, for what the host dials out with its identity.
    pub fn endpoint(&self) -> &iroh::Endpoint {
        &self.endpoint
    }

    /// Returns the next connection to serve. Individual handshake failures
    /// are reported without stopping the listener.
    pub async fn accept(&mut self) -> Option<anyhow::Result<Accepted>> {
        loop {
            if !self.accepting && self.attempts.is_empty() {
                return None;
            }
            if self.attempts.is_empty() {
                let incoming = self.endpoint.accept().await?;
                self.spawn_attempt(incoming);
                continue;
            }
            tokio::select! {
                biased;
                completed = self.attempts.join_next() => {
                    if let Some(result) = completed.and_then(finish_auth_attempt) {
                        return Some(result);
                    }
                }
                incoming = self.endpoint.accept(), if self.accepting => {
                    match incoming {
                        Some(incoming) => self.spawn_attempt(incoming),
                        None => self.accepting = false,
                    }
                }
            }
        }
    }

    fn spawn_attempt(&mut self, incoming: iroh::endpoint::Incoming) {
        self.attempts.spawn(authenticate_incoming_iroh(
            incoming,
            self.alpn.clone(),
            self.auth.clone(),
            self.enrollments.clone(),
            self.approved_bi_streams,
        ));
    }

    /// Gracefully closes the endpoint and cancels outstanding authentication
    /// attempts. Dropping the listener aborts attempts without waiting.
    pub async fn close(mut self) {
        self.endpoint.close().await;
        self.attempts.shutdown().await;
        if let Some(ipc) = self.ipc.take()
            && let Err(error) = ipc.close().await
        {
            eprintln!("rho-agent-host: IPC socket did not close cleanly: {error}");
        }
    }
}

/// Returns the default outbound TLS `CryptoProvider` for rho processes:
/// `X25519MLKEM768` first (post-quantum hybrid), `SECP384R1` (P-384) second
/// as the NSA-approved classical stopgap, and 256-bit curves only as last-resort
/// compatibility with third-party servers.
///
/// Peer-to-peer rho iroh endpoints never use this provider's classical fallback;
/// they enforce `X25519MLKEM768`-only + `ML-DSA-65`-only inside `iroh`.
#[cfg(any(feature = "server", feature = "native-client"))]
pub fn preferred_outbound_crypto_provider() -> rustls::crypto::CryptoProvider {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups = vec![
        rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768,
        rustls::crypto::aws_lc_rs::kx_group::SECP384R1,
        rustls::crypto::aws_lc_rs::kx_group::X25519,
        rustls::crypto::aws_lc_rs::kx_group::SECP256R1,
    ];
    provider
}

#[cfg(any(feature = "server", feature = "native-client"))]
pub fn install_crypto_provider() -> anyhow::Result<()> {
    // Another thread may install it between the check and the install;
    // the one that lands is as good.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = preferred_outbound_crypto_provider().install_default();
    }
    anyhow::ensure!(
        rustls::crypto::CryptoProvider::get_default().is_some(),
        "failed to install the AWS-LC rustls crypto provider"
    );
    Ok(())
}

#[cfg(feature = "server")]
fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// The host's post-quantum ML-DSA-65 identity, made on first use and kept in
/// its database: what names the host to its clients and GCCP peers.
#[cfg(feature = "server")]
pub async fn server_endpoint_id(db: &rho_db::RhoDb) -> anyhow::Result<[u8; 32]> {
    Ok(*load_or_create_server_pq_secret(db).await?.id().as_bytes())
}

#[cfg(feature = "server")]
async fn load_or_create_server_secret(db: &rho_db::RhoDb) -> anyhow::Result<iroh::SecretKey> {
    let mut write = db.write().await;
    let mut table = write.open_table(IROH_SERVER_SECRET);
    if let Some(secret) = table.get(()) {
        return Ok(iroh::SecretKey::from_bytes(secret.value()));
    }

    let secret = iroh::SecretKey::generate().to_bytes();
    table.insert((), &secret);
    drop(table);
    write.commit();
    Ok(iroh::SecretKey::from_bytes(&secret))
}

#[cfg(feature = "server")]
async fn load_or_create_server_pq_secret(
    db: &rho_db::RhoDb,
) -> anyhow::Result<iroh::tls::PqSecretKey> {
    let mut write = db.write().await;
    let mut table = write.open_table(IROH_SERVER_PQ_SECRET);
    if let Some(secret) = table.get(()) {
        return Ok(iroh::tls::PqSecretKey::from_bytes(secret.value()));
    }

    let secret = iroh::tls::PqSecretKey::generate().to_bytes();
    table.insert((), &secret);
    drop(table);
    write.commit();
    Ok(iroh::tls::PqSecretKey::from_bytes(&secret))
}

#[cfg(feature = "server")]
fn finish_auth_attempt(
    joined: Result<anyhow::Result<Option<Accepted>>, tokio::task::JoinError>,
) -> Option<anyhow::Result<Accepted>> {
    match joined {
        Ok(Ok(Some(connection))) => Some(Ok(connection)),
        Ok(Ok(None)) => None,
        Ok(Err(error)) => Some(Err(error)),
        Err(error) => Some(Err(anyhow::anyhow!(
            "iroh authentication task failed: {error}"
        ))),
    }
}

#[cfg(feature = "server")]
async fn authenticate_incoming_iroh(
    incoming: iroh::endpoint::Incoming,
    alpn: Vec<u8>,
    auth: rho_iroh_auth::IrohAuth,
    enrollments: std::sync::Arc<tokio::sync::Semaphore>,
    approved_bi_streams: u32,
) -> anyhow::Result<Option<Accepted>> {
    // Over the IPC socket, which only this user reaches: the user's own
    // process, trusted as the Unix socket's callers were.
    let local = matches!(
        incoming.remote_addr(),
        iroh::endpoint::IncomingAddr::Custom(addr)
            if addr.id() == iroh_ipc_transport::IPC_TRANSPORT_ID
    );
    let connection = incoming.await.context("accept iroh connection")?;
    let Some(remote_pq_id) = connection.remote_pq_id() else {
        connection.close(0u32.into(), b"post-quantum ML-DSA-65 identity required");
        return Ok(None);
    };
    // The handshake settles on an ALPN the endpoint serves, so any other
    // than the application's is GCCP's. A client is not a GCCP host: only
    // the approval as one counts here.
    if connection.alpn() != alpn.as_slice() {
        if auth.is_gccp_host(remote_pq_id).await {
            return Ok(Some(Accepted::GccpHost(connection)));
        }
        connection.close(0u32.into(), b"");
        return Ok(None);
    }
    if local {
        auth.trust_in_memory(remote_pq_id).await;
    }
    let preapproved = auth.preapprove_endpoint(remote_pq_id).await;
    let enrollment_permit = if preapproved.is_some() {
        None
    } else {
        match tokio::time::timeout(AUTH_TIMEOUT, enrollments.acquire_owned()).await {
            Ok(Ok(permit)) => Some(permit),
            Ok(Err(_)) => return Ok(None),
            Err(_) => {
                connection.close(0u32.into(), b"iroh enrollment capacity unavailable");
                return Ok(None);
            }
        }
    };
    match authenticate_iroh_server(&auth, &connection, preapproved).await {
        Ok(rho_iroh_auth::ServerAuthDecision::Approved) => {
            connection.set_max_concurrent_bi_streams(approved_bi_streams.into());
            drop(enrollment_permit);
            let origin = match local {
                true => ClientOrigin::ThisMachine,
                false => ClientOrigin::Network,
            };
            Ok(Some(Accepted::Client(connection, origin)))
        }
        Ok(
            rho_iroh_auth::ServerAuthDecision::EnrollmentRequired(_)
            | rho_iroh_auth::ServerAuthDecision::Unavailable,
        ) => {
            connection.close(0u32.into(), b"iroh authentication required");
            Ok(None)
        }
        Err(error) => {
            connection.close(0u32.into(), b"iroh authentication failed");
            Err(error.context("authenticate iroh connection"))
        }
    }
}

type BoxReader = Box<dyn AsyncRead + Unpin + Send>;
type BoxWriter = Box<dyn AsyncWrite + Unpin + Send>;

/// Decompressed receive half of one application stream.
pub struct Reader {
    inner: ZstdDecoder<BufReader<BoxReader>>,
}

impl Reader {
    pub fn new<R>(reader: R) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let reader = BufReader::new(Box::new(reader) as BoxReader);
        Self {
            inner: ZstdDecoder::with_params(reader, &[DParameter::window_log_max(ZSTD_WINDOW_LOG)]),
        }
    }
}

impl AsyncRead for Reader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buffer)
    }
}

/// Compressed send half of one application stream.
pub struct Writer {
    inner: ZstdEncoder<BoxWriter>,
}

impl Writer {
    pub fn new<W>(writer: W) -> Self
    where
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self {
            inner: ZstdEncoder::with_quality_and_params(
                Box::new(writer) as BoxWriter,
                Level::Precise(ZSTD_LEVEL),
                &[
                    CParameter::window_log(ZSTD_WINDOW_LOG),
                    CParameter::content_size_flag(false),
                ],
            ),
        }
    }
}

impl AsyncWrite for Writer {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buffer)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// A bidirectional compressed application stream.
pub struct Stream {
    reader: Reader,
    writer: Writer,
}

impl Stream {
    pub fn new<R, W>(reader: R, writer: W) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self {
            reader: Reader::new(reader),
            writer: Writer::new(writer),
        }
    }

    pub fn into_split(self) -> (Reader, Writer) {
        (self.reader, self.writer)
    }

    /// Starts one supervised, bounded typed pump after any service-specific
    /// handshake has completed.
    pub fn into_channel<Tx, Rx>(self, config: ChannelConfig) -> FramedChannel<Tx, Rx>
    where
        Tx: Packer + Send + Sync + 'static,
        Rx: Unpacker + Send + 'static,
    {
        assert!(config.tx_capacity > 0, "tx capacity must be nonzero");
        assert!(config.rx_capacity > 0, "rx capacity must be nonzero");
        let (mut reader, mut writer) = self.into_split();
        let (outgoing, mut outgoing_rx) = futures::channel::mpsc::channel(config.tx_capacity);
        let (mut incoming_tx, incoming) = futures::channel::mpsc::channel(config.rx_capacity);
        let channel_future = async move {
            let mut writer_errors = incoming_tx.clone();
            let reader_loop = async move {
                loop {
                    match read_frame::<_, Rx>(&mut reader, config.rx_limit).await {
                        Ok((message, _)) => incoming_tx
                            .send(Ok(message))
                            .await
                            .map_err(|_| anyhow::anyhow!("framed channel receiver dropped"))?,
                        Err(error) => {
                            let message = error.to_string();
                            let _ = incoming_tx.send(Err(error)).await;
                            anyhow::bail!(message);
                        }
                    }
                }
            };
            let writer_loop = async move {
                while let Some(message) = outgoing_rx.next().await {
                    if let Err(error) = write_frame(&mut writer, &message, config.tx_limit).await {
                        let message = error.to_string();
                        let _ = writer_errors.send(Err(error)).await;
                        anyhow::bail!(message);
                    }
                }
                writer.shutdown().await.context("close framed channel")
            };
            // The loops are independently polled: backpressure in either
            // direction never disables progress in the reverse direction.
            let _: anyhow::Result<((), ())> = tokio::try_join!(reader_loop, writer_loop);
        };
        let task = tokio::spawn(channel_future);
        FramedChannel {
            outgoing,
            incoming,
            task: ChannelTask { task: Some(task) },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ChannelConfig {
    pub tx_limit: usize,
    pub rx_limit: usize,
    pub tx_capacity: usize,
    pub rx_capacity: usize,
}

pub struct FramedChannel<Tx, Rx> {
    outgoing: futures::channel::mpsc::Sender<Tx>,
    incoming: futures::channel::mpsc::Receiver<anyhow::Result<Rx>>,
    task: ChannelTask,
}

impl<Tx, Rx> FramedChannel<Tx, Rx> {
    pub fn into_parts(
        self,
    ) -> (
        futures::channel::mpsc::Sender<Tx>,
        futures::channel::mpsc::Receiver<anyhow::Result<Rx>>,
        ChannelTask,
    ) {
        (self.outgoing, self.incoming, self.task)
    }
}

/// Aborts both channel directions when the owning application surface drops.
pub struct ChannelTask {
    task: Option<tokio::task::JoinHandle<()>>,
}

impl ChannelTask {
    /// Waits for a sender-driven graceful half-close and peer EOF.
    pub async fn join(mut self) -> Result<(), tokio::task::JoinError> {
        self.task.take().expect("channel task already joined").await
    }
}

impl Drop for ChannelTask {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().reader).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().writer).poll_write(cx, buffer)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().writer).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().writer).poll_shutdown(cx)
    }
}

/// A reusable way to open an application stream to a host. Authentication
/// and endpoint ownership remain with the caller.
#[derive(Clone)]
pub enum Dialer {
    Iroh {
        connection: iroh::endpoint::Connection,
        media: moq_tokio::shared_iroh::Mux,
    },
    /// A host in this process: each stream is an in-memory pipe whose far
    /// end goes to the host. Nothing on it needs a reactor, so what runs
    /// over it can run on any executor.
    InProcess(tokio::sync::mpsc::UnboundedSender<Stream>),
}

impl Dialer {
    pub async fn open(&self, priority: Option<i32>) -> anyhow::Result<Stream> {
        match self {
            Self::Iroh { connection, .. } => {
                let (send, recv) = connection.open_bi().await.context("open iroh stream")?;
                if let Some(priority) = priority {
                    send.set_priority(priority)
                        .context("set iroh stream priority")?;
                }
                Ok(Stream::new(recv, send))
            }
            Self::InProcess(host) => {
                let (near, far) = tokio::io::duplex(IN_PROCESS_BUFFER);
                let (far_reader, far_writer) = tokio::io::split(far);
                host.send(Stream::new(far_reader, far_writer))
                    .map_err(|_| anyhow::anyhow!("the in-process host has gone"))?;
                let (reader, writer) = tokio::io::split(near);
                Ok(Stream::new(reader, writer))
            }
        }
    }
}

/// How much one direction of an in-process stream holds before its writer
/// waits for the reader.
const IN_PROCESS_BUFFER: usize = 1 << 20;

/// Packs and writes one bounded, length-prefixed Senax frame. The returned
/// length is the uncompressed payload length.
pub async fn write_frame<W, T>(writer: &mut W, value: &T, max_len: usize) -> anyhow::Result<usize>
where
    W: AsyncWrite + Unpin,
    T: Packer,
{
    let payload = senax_encoder::pack(value).context("pack protocol frame")?;
    if payload.len() > max_len {
        bail!("protocol frame length {} exceeds {max_len}", payload.len());
    }
    let len: u32 = payload
        .len()
        .try_into()
        .context("protocol frame too large")?;
    writer
        .write_u32_le(len)
        .await
        .context("write frame length")?;
    writer
        .write_all(&payload)
        .await
        .context("write frame payload")?;
    // A streaming encoder may otherwise retain a complete small message and
    // deadlock a request/response exchange waiting on its peer.
    writer.flush().await.context("flush frame")?;
    Ok(payload.len())
}

/// Reads and decodes one bounded Senax frame. The returned length is the
/// uncompressed payload length.
pub async fn read_frame<R, T>(reader: &mut R, max_len: usize) -> anyhow::Result<(T, usize)>
where
    R: AsyncRead + Unpin,
    T: Unpacker,
{
    read_frame_optional(reader, max_len)
        .await?
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into())
}

/// Reads and decodes one bounded frame, returning `None` only for clean EOF
/// before any bytes of the next decompressed length prefix.
pub async fn read_frame_optional<R, T>(
    reader: &mut R,
    max_len: usize,
) -> anyhow::Result<Option<(T, usize)>>
where
    R: AsyncRead + Unpin,
    T: Unpacker,
{
    let Some((payload, ())) = read_frame_with_optional(reader, max_len, |_| async {}).await? else {
        return Ok(None);
    };
    let len = payload.len();
    let mut payload = payload.as_slice();
    let value = senax_encoder::unpack(&mut payload).context("unpack protocol frame")?;
    anyhow::ensure!(payload.is_empty(), "trailing bytes in protocol frame");
    Ok(Some((value, len)))
}

/// Reads one bounded frame while allowing a caller to reserve its declared
/// uncompressed allocation before memory is committed.
pub async fn read_frame_with<R, F, Fut, A>(
    reader: &mut R,
    max_len: usize,
    reserve: F,
) -> anyhow::Result<(Vec<u8>, A)>
where
    R: AsyncRead + Unpin,
    F: FnOnce(usize) -> Fut,
    Fut: Future<Output = A>,
{
    read_frame_with_optional(reader, max_len, reserve)
        .await?
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into())
}

/// Reads one bounded frame, returning `None` only for clean EOF before any
/// bytes of the next decompressed length prefix.
pub async fn read_frame_with_optional<R, F, Fut, A>(
    reader: &mut R,
    max_len: usize,
    reserve: F,
) -> anyhow::Result<Option<(Vec<u8>, A)>>
where
    R: AsyncRead + Unpin,
    F: FnOnce(usize) -> Fut,
    Fut: Future<Output = A>,
{
    let mut prefix = [0_u8; size_of::<u32>()];
    let first = reader
        .read(&mut prefix[..1])
        .await
        .context("read frame length")?;
    if first == 0 {
        return Ok(None);
    }
    reader
        .read_exact(&mut prefix[1..])
        .await
        .context("read frame length")?;
    let len = u32::from_le_bytes(prefix) as usize;
    if len > max_len {
        bail!("protocol frame length {len} exceeds {max_len}");
    }
    let allocation = reserve(len).await;
    let mut payload = vec![0; len];
    reader
        .read_exact(&mut payload)
        .await
        .context("read frame payload")?;
    Ok(Some((payload, allocation)))
}

/// Copies raw stream bytes while flushing every chunk and half-closing the
/// destination at EOF. This is required when the destination is a streaming
/// compressor and the byte protocol has request/response boundaries unknown
/// to this layer.
pub async fn copy_flush<R, W>(reader: &mut R, writer: &mut W) -> anyhow::Result<u64>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut total = 0_u64;
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        let read = reader.read(&mut buffer).await.context("read raw stream")?;
        if read == 0 {
            writer.shutdown().await.context("half-close raw stream")?;
            return Ok(total);
        }
        writer
            .write_all(&buffer[..read])
            .await
            .context("write raw stream")?;
        writer.flush().await.context("flush raw stream")?;
        total = total.saturating_add(read as u64);
    }
}

/// Relays two raw byte streams in both directions with compression-safe flush
/// and half-close semantics.
pub async fn relay_bidirectional<A, B>(a: A, b: B) -> anyhow::Result<(u64, u64)>
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let (mut a_read, mut a_write) = tokio::io::split(a);
    let (mut b_read, mut b_write) = tokio::io::split(b);
    tokio::try_join!(
        copy_flush(&mut a_read, &mut b_write),
        copy_flush(&mut b_read, &mut a_write),
    )
}

/// Stream-scoped media routing on the existing authenticated connection.
pub use moq_tokio::shared_iroh as media;

/// Route a media stream or return an ordinary compressed application stream.
/// Authentication must finish before this function is called.
pub async fn accept_iroh_stream(
    media: &media::Mux,
    send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) -> anyhow::Result<Option<(Reader, iroh::endpoint::SendStream)>> {
    tokio::time::timeout(PREFACE_TIMEOUT, async {
        let mut prefix = [0; 1];
        recv.read_exact(&mut prefix).await?;
        if prefix[0] == media::PREFIX {
            media.route_bi(send, recv).await?;
            return Ok(None);
        }
        anyhow::ensure!(prefix[0] == 0x28, "invalid RPC stream prefix");
        Ok(Some((
            Reader::new(std::io::Cursor::new(prefix).chain(recv)),
            send,
        )))
    })
    .await
    .map_err(|_| anyhow::anyhow!("application stream preface timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel_config() -> ChannelConfig {
        ChannelConfig {
            tx_limit: 128 * 1024,
            rx_limit: 1024,
            tx_capacity: 1,
            rx_capacity: 1,
        }
    }

    #[cfg(feature = "native-client")]
    #[test]
    fn a_client_offers_the_epochs_around_its_own() {
        let offered = other_epochs(b"rho/ui/73");
        assert_eq!(offered.len(), 48);
        assert_eq!(offered.first().unwrap(), b"rho/ui/49");
        assert_eq!(offered.last().unwrap(), b"rho/ui/97");
        assert!(offered.iter().all(|alpn| alpn != b"rho/ui/73"));
        assert!(offered.contains(&b"rho/ui/72".to_vec()));
        assert!(offered.contains(&b"rho/ui/74".to_vec()));
        assert_eq!(other_epochs(b"rho/ui/3").first().unwrap(), b"rho/ui/0");
        assert!(other_epochs(b"gccp").is_empty());
    }

    /// A host on an older epoch and one on a newer one each finish the
    /// handshake and are named by the epoch they speak; one on ours is
    /// simply connected.
    #[cfg(feature = "native-client")]
    #[tokio::test]
    async fn a_host_on_another_epoch_says_which_it_speaks() -> anyhow::Result<()> {
        install_crypto_provider()?;
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            let bind = || {
                iroh::Endpoint::builder(iroh::endpoint::presets::N0DisableRelay)
                    .pq_identity_key(iroh::tls::PqSecretKey::generate())
            };
            let client = bind().bind().await?;
            for (speaks, mismatch) in [
                ("rho/ui/72", true),
                ("rho/ui/80", true),
                ("rho/ui/73", false),
            ] {
                let host = bind()
                    .alpns(vec![speaks.as_bytes().to_vec()])
                    .bind()
                    .await?;
                let host_pq = host.pq_id().unwrap();
                let accepting = host.clone();
                let accepted = tokio::spawn(async move {
                    let connection = accepting.accept().await?.await.ok()?;
                    connection.closed().await;
                    Some(())
                });
                let dialed = connect_on_epoch(&client, host.addr(), host_pq, b"rho/ui/73").await;
                match (dialed, mismatch) {
                    (Err(error), true) => assert_eq!(
                        error.downcast_ref::<WireMismatch>(),
                        Some(&WireMismatch {
                            host: speaks.to_owned(),
                            ours: "rho/ui/73".to_owned(),
                        }),
                        "{error:#}"
                    ),
                    (Ok(connection), false) => {
                        assert_eq!(connection.alpn(), b"rho/ui/73");
                        assert_eq!(connection.remote_pq_id(), Some(host_pq));
                        connection.close(0u32.into(), b"");
                    }
                    (dialed, _) => panic!("{speaks}: {:?}", dialed.map(|_| ())),
                }
                let _ = accepted.await;
                host.close().await;
            }
            anyhow::Ok(())
        })
        .await?
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn server_secret_is_persisted_in_database() {
        let temp = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(temp.path().join("rho.redb"));

        let first = load_or_create_server_secret(&db).await.unwrap();
        let second = load_or_create_server_secret(&db).await.unwrap();
        assert_eq!(first.public(), second.public());

        let first_pq = load_or_create_server_pq_secret(&db).await.unwrap();
        let second_pq = load_or_create_server_pq_secret(&db).await.unwrap();
        assert_eq!(first_pq.id(), second_pq.id());
    }

    /// Each approval is for its own protocol. A GCCP host gets through on
    /// the GCCP ALPN and is a stranger on the application's; a client gets
    /// through on the application ALPN and is a stranger on GCCP's; an
    /// endpoint nobody approved gets through on neither; and a legacy
    /// Ed25519-only peer or wrong ML-DSA-65 identity is rejected at TLS.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn an_endpoint_gets_through_only_as_what_it_was_approved_for() -> anyhow::Result<()> {
        install_crypto_provider()?;
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            let temp = tempfile::tempdir()?;
            let db = rho_db::RhoDb::open(temp.path().join("rho.redb"));
            let secret = load_or_create_server_secret(&db).await?;
            let pq_secret = load_or_create_server_pq_secret(&db).await?;
            let host_pq_id = pq_secret.id();
            let auth = rho_iroh_auth::IrohAuth::new(db.clone(), secret.public(), host_pq_id);
            let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0DisableRelay)
                .secret_key(secret)
                .pq_identity_key(pq_secret)
                .alpns(vec![b"app".to_vec(), b"gccp".to_vec()])
                .bind()
                .await?;
            let address = endpoint.addr();
            let mut listener =
                AuthenticatedIrohListener::new(endpoint, b"app".to_vec(), auth.clone(), 4)?;
            let (accepted, mut through) = tokio::sync::mpsc::unbounded_channel();
            let listening = tokio::spawn(async move {
                while let Some(next) = listener.accept().await {
                    if let Ok(next) = next {
                        accepted.send(next).unwrap();
                    }
                }
            });
            let bind_pq = || {
                iroh::Endpoint::builder(iroh::endpoint::presets::N0DisableRelay)
                    .pq_identity_key(iroh::tls::PqSecretKey::generate())
                    .bind()
            };
            let (stranger, host, client) = (bind_pq().await?, bind_pq().await?, bind_pq().await?);
            let host_client_pq = host.pq_id().unwrap();
            let client_pq = client.pq_id().unwrap();
            {
                let mut write = db.write().await;
                rho_iroh_auth::gccp_hosts::init(&mut write);
                rho_iroh_auth::gccp_hosts::approve(
                    &mut write,
                    host_client_pq.as_bytes(),
                    "a".into(),
                );
                write.commit();
            }
            auth.trust_in_memory(client_pq).await;

            // Legacy Ed25519-only peer cannot finish TLS against the PQ listener.
            let legacy = iroh::Endpoint::builder(iroh::endpoint::presets::N0DisableRelay)
                .bind()
                .await?;
            assert!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    legacy.connect(address.clone(), b"app"),
                )
                .await
                .is_err_and(|_| true)
                    || legacy.connect(address.clone(), b"app").await.is_err()
            );

            // Wrong expected ML-DSA-65 identity is rejected at TLS verification.
            let wrong_pq = iroh::tls::PqSecretKey::generate().id();
            assert!(
                client
                    .connect_with_opts(
                        address.clone(),
                        b"app",
                        iroh::endpoint::ConnectOptions::new().with_expected_pq_id(wrong_pq),
                    )
                    .await?
                    .await
                    .is_err()
            );

            let opts = || iroh::endpoint::ConnectOptions::new().with_expected_pq_id(host_pq_id);

            // On the GCCP ALPN: the host alone.
            for (endpoint, approved) in [(&stranger, false), (&client, false), (&host, true)] {
                let connection = endpoint
                    .connect_with_opts(address.clone(), b"gccp", opts())
                    .await?
                    .await?;
                if approved {
                    let Some(Accepted::GccpHost(accepted)) = through.recv().await else {
                        panic!("a GCCP host did not get through as one");
                    };
                    assert_eq!(accepted.remote_pq_id(), endpoint.pq_id());
                    assert_eq!(accepted.remote_id(), endpoint.id());
                } else {
                    connection.closed().await;
                }
            }
            // On the application ALPN: the client alone.
            for (endpoint, approved) in [(&stranger, false), (&host, false), (&client, true)] {
                let connection = endpoint
                    .connect_with_opts(address.clone(), b"app", opts())
                    .await?
                    .await?;
                let said =
                    authenticate_iroh_client(&connection, endpoint.pq_id().unwrap(), None).await?;
                if approved {
                    assert_eq!(said, rho_iroh_auth::ClientAuthResult::Approved);
                    let Some(Accepted::Client(accepted, _)) = through.recv().await else {
                        panic!("a client did not get through as one");
                    };
                    assert_eq!(accepted.remote_pq_id(), endpoint.pq_id());
                    assert_eq!(accepted.remote_id(), endpoint.id());
                } else {
                    assert!(
                        matches!(said, rho_iroh_auth::ClientAuthResult::EnrollmentRequired(_)),
                        "{said:?}"
                    );
                    connection.closed().await;
                }
            }
            assert!(through.try_recv().is_err(), "nothing else got through");
            listening.abort();
            Ok(())
        })
        .await?
    }

    /// Revoking a client's key closes the connections it has open, as well
    /// as turning it away next time; another client's connection stays.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn a_revoked_client_loses_its_open_connection() -> anyhow::Result<()> {
        install_crypto_provider()?;
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            let temp = tempfile::tempdir()?;
            let db = rho_db::RhoDb::open(temp.path().join("rho.redb"));
            let secret = load_or_create_server_secret(&db).await?;
            let pq_secret = load_or_create_server_pq_secret(&db).await?;
            let host_pq_id = pq_secret.id();
            let auth = rho_iroh_auth::IrohAuth::new(db.clone(), secret.public(), host_pq_id);
            let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0DisableRelay)
                .secret_key(secret)
                .pq_identity_key(pq_secret)
                .alpns(vec![b"app".to_vec()])
                .bind()
                .await?;
            let address = endpoint.addr();
            let mut listener =
                AuthenticatedIrohListener::new(endpoint, b"app".to_vec(), auth.clone(), 4)?;
            let (accepted, mut through) = tokio::sync::mpsc::unbounded_channel();
            let listening = tokio::spawn(async move {
                while let Some(next) = listener.accept().await {
                    if let Ok(Accepted::Client(next, _)) = next {
                        accepted.send(next).unwrap();
                    }
                }
            });
            let bind_pq = || {
                iroh::Endpoint::builder(iroh::endpoint::presets::N0DisableRelay)
                    .pq_identity_key(iroh::tls::PqSecretKey::generate())
                    .bind()
            };
            let opts = || iroh::endpoint::ConnectOptions::new().with_expected_pq_id(host_pq_id);
            // Each trusted for good, as a pairing link trusts a device.
            let mut open = Vec::new();
            for device in [bind_pq().await?, bind_pq().await?] {
                let key = auth.mint_pairing_key().await;
                let connection = device
                    .connect_with_opts(address.clone(), b"app", opts())
                    .await?
                    .await?;
                let said =
                    authenticate_iroh_client(&connection, device.pq_id().unwrap(), Some(&key))
                        .await?;
                assert_eq!(said, rho_iroh_auth::ClientAuthResult::Approved);
                let held = through.recv().await.expect("admitted");
                assert_eq!(held.remote_pq_id(), device.pq_id());
                open.push((device, connection, held));
            }
            let [
                (lost, lost_connection, _lost_held),
                (kept, kept_connection, kept_held),
            ] = <[_; 2]>::try_from(open).ok().unwrap();

            assert!(auth.revoke(lost.pq_id().unwrap()).await);
            let reason = lost_connection.closed().await;
            assert!(
                matches!(&reason, iroh::endpoint::ConnectionError::ApplicationClosed(close)
                    if &close.reason[..] == b"this device's key was revoked"),
                "{reason:?}"
            );
            // The other device's connection still carries streams.
            let (mut send, recv) = kept_connection.open_bi().await?;
            send.write_all(b"x").await?;
            let (_, mut on_host) = kept_held.accept_bi().await?;
            let mut byte = [0; 1];
            on_host.read_exact(&mut byte).await?;
            assert_eq!(&byte, b"x");
            drop(recv);
            assert!(kept_connection.close_reason().is_none());

            // And the lost device is a stranger now.
            let again = lost
                .connect_with_opts(address.clone(), b"app", opts())
                .await?
                .await?;
            let said = authenticate_iroh_client(&again, lost.pq_id().unwrap(), None).await?;
            assert!(
                matches!(said, rho_iroh_auth::ClientAuthResult::EnrollmentRequired(_)),
                "{said:?}"
            );
            drop(kept);
            listening.abort();
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn frames_round_trip_before_stream_shutdown() {
        let (left, right) = tokio::io::duplex(4096);
        let (left_read, left_write) = tokio::io::split(left);
        let (right_read, right_write) = tokio::io::split(right);
        let mut sender = Stream::new(left_read, left_write);
        let mut receiver = Stream::new(right_read, right_write);

        write_frame(&mut sender, &"hello zstd".to_owned(), 1024)
            .await
            .unwrap();
        let (message, _): (String, _) = read_frame(&mut receiver, 1024).await.unwrap();
        assert_eq!(message, "hello zstd");
    }

    #[tokio::test]
    async fn clean_stream_shutdown_after_frame_returns_eof() {
        let (left, right) = tokio::io::duplex(4096);
        let (_, mut writer) = Stream::new(tokio::io::empty(), left).into_split();
        let (mut reader, _) = Stream::new(right, tokio::io::sink()).into_split();

        write_frame(&mut writer, &"last frame".to_owned(), 1024)
            .await
            .unwrap();
        writer.shutdown().await.unwrap();

        let (message, _): (String, _) = read_frame(&mut reader, 1024).await.unwrap();
        assert_eq!(message, "last frame");
        assert!(
            read_frame_optional::<_, String>(&mut reader, 1024)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn unfinished_zstd_stream_after_frame_is_an_error() {
        let (left, right) = tokio::io::duplex(4096);
        let (_, mut writer) = Stream::new(tokio::io::empty(), left).into_split();
        let (mut reader, _) = Stream::new(right, tokio::io::sink()).into_split();

        write_frame(&mut writer, &"last frame".to_owned(), 1024)
            .await
            .unwrap();
        drop(writer);

        let (message, _): (String, _) = read_frame(&mut reader, 1024).await.unwrap();
        assert_eq!(message, "last frame");
        let error = read_frame_optional::<_, String>(&mut reader, 1024)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("zstd stream did not finish"));
    }

    #[tokio::test]
    async fn declared_frame_limit_is_checked_after_decompression() {
        let (left, right) = tokio::io::duplex(4096);
        let (_, mut writer) = Stream::new(tokio::io::empty(), left).into_split();
        let (mut reader, _) = Stream::new(right, tokio::io::sink()).into_split();
        writer.write_u32_le(33).await.unwrap();
        writer.flush().await.unwrap();

        let error = read_frame::<_, String>(&mut reader, 32).await.unwrap_err();
        assert!(error.to_string().contains("exceeds 32"));
    }

    #[tokio::test]
    async fn raw_copy_flushes_before_source_eof() {
        let (source_client, source_relay) = tokio::io::duplex(4096);
        let (wire_send, wire_recv) = tokio::io::duplex(4096);
        let (_, mut compressed) = Stream::new(tokio::io::empty(), wire_send).into_split();
        let (mut decompressed, _) = Stream::new(wire_recv, tokio::io::sink()).into_split();
        let (source_read, mut source_write) = tokio::io::split(source_client);
        let copy = tokio::spawn(async move {
            let mut source_relay = source_relay;
            copy_flush(&mut source_relay, &mut compressed).await
        });

        source_write.write_all(b"pkt").await.unwrap();
        source_write.flush().await.unwrap();
        let mut received = [0; 3];
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            decompressed.read_exact(&mut received),
        )
        .await
        .expect("chunk must arrive before EOF")
        .unwrap();
        assert_eq!(&received, b"pkt");

        drop(source_read);
        drop(source_write);
        copy.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn channel_receives_while_outbound_write_is_blocked() {
        let (left, right) = tokio::io::duplex(64);
        let (left_read, left_write) = tokio::io::split(left);
        let (right_read, right_write) = tokio::io::split(right);
        let FramedChannel {
            mut outgoing,
            mut incoming,
            task,
        } = Stream::new(left_read, left_write).into_channel::<String, String>(channel_config());
        // This deliberately compresses poorly and is much larger than the
        // undrained 64-byte outbound transport buffer.
        let outbound: String = (0..64 * 1024)
            .map(|index| char::from_u32(33 + ((index * 7919) % 90) as u32).unwrap())
            .collect();
        outgoing.send(outbound).await.unwrap();
        tokio::task::yield_now().await;

        let mut peer = Stream::new(right_read, right_write);
        write_frame(&mut peer, &"inbound still progresses".to_owned(), 1024)
            .await
            .unwrap();
        let received = tokio::time::timeout(std::time::Duration::from_secs(1), incoming.next())
            .await
            .expect("outbound backpressure must not disable inbound polling")
            .unwrap()
            .unwrap();
        assert_eq!(received, "inbound still progresses");
        drop(task);
    }

    #[tokio::test]
    async fn channel_join_finishes_zstd_but_drop_cancels() {
        let (left, right) = tokio::io::duplex(4096);
        let (left_read, left_write) = tokio::io::split(left);
        let (right_read, right_write) = tokio::io::split(right);
        let (outgoing, mut incoming, task) = Stream::new(left_read, left_write)
            .into_channel::<String, String>(channel_config())
            .into_parts();
        let peer = tokio::spawn(async move {
            let mut peer = Stream::new(right_read, right_write);
            let mut bytes = Vec::new();
            peer.read_to_end(&mut bytes).await.unwrap();
            peer.shutdown().await.unwrap();
        });
        drop(outgoing);
        // Retain and drain the receive queue so the reader loop can observe
        // the peer's matching half-close rather than being cancelled.
        let drain = tokio::spawn(async move { while incoming.next().await.is_some() {} });
        tokio::time::timeout(std::time::Duration::from_secs(1), task.join())
            .await
            .expect("graceful channel join timed out")
            .unwrap();
        peer.await.unwrap();
        drain.await.unwrap();

        let (left, mut right) = tokio::io::duplex(4096);
        let (left_read, left_write) = tokio::io::split(left);
        let (_, _, task) = Stream::new(left_read, left_write)
            .into_channel::<String, String>(channel_config())
            .into_parts();
        drop(task);
        let mut byte = [0];
        let read = tokio::time::timeout(std::time::Duration::from_secs(1), right.read(&mut byte))
            .await
            .expect("dropping ChannelTask must cancel its transport")
            .unwrap();
        assert_eq!(read, 0);
    }
}
