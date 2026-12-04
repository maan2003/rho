//! Worker-owned runtimes, host-service client, and workset execution.

pub(crate) mod claude;
pub(crate) mod host_client;
mod image_tool;
pub mod native;
pub(crate) mod permissions;
pub(crate) mod python;
mod runtime;
pub(crate) mod shared;
mod slack;
pub mod terminal;
mod workset;
mod zulip;

use crate::ipc::protocol;

/// Entry point of the companion process; callers must not have started threads.
pub fn worker_main(factory: crate::inference::WorkerFactory) -> anyhow::Result<()> {
    use std::io::Read as _;
    let mut socket = runtime::control_socket()?;
    let requests = runtime::requests_socket()?;
    let mut length = [0; 4];
    socket.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    anyhow::ensure!(length <= 1024 * 1024, "oversized workset startup");
    let mut bytes = vec![0; length];
    socket.read_exact(&mut bytes)?;
    let mut startup: protocol::Startup = senax_encoder::decode(&mut bytes.as_slice())
        .map_err(|_| anyhow::anyhow!("invalid workset startup"))?;
    anyhow::ensure!(
        startup.version == protocol::VERSION,
        "workset protocol mismatch"
    );
    let config_home = startup.claude.config_home().to_owned();
    unsafe {
        startup.layout.build()?;
    }
    // Only a workset's namespace can take the mounts; the host process
    // runs no Claude agent.
    if startup.layout.mount.is_some() {
        startup.claude = rho_claude::namespace::install_sources(
            &startup.claude,
            std::path::Path::new("/"),
            startup.layout.state.as_std_path(),
            config_home,
        )?;
    }
    unsafe { startup.layout.enter()? };
    // Returns freed memory to the system while the workset is idle. Started
    // only now: unsharing the user namespace needs a single thread.
    tikv_jemalloc_ctl::background_thread::write(true)
        .map_err(|error| anyhow::anyhow!("start jemalloc background thread: {error}"))?;
    // This process owns provider transports, but does not start the agent
    // host's RPC listener (which installs its own TLS provider). Enforce
    // TLS 1.3 only, preferring post-quantum hybrid X25519MLKEM768 first and
    // P-384 second.
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups = vec![
        rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768,
        rustls::crypto::aws_lc_rs::kx_group::SECP384R1,
        rustls::crypto::aws_lc_rs::kx_group::X25519,
        rustls::crypto::aws_lc_rs::kx_group::SECP256R1,
    ];
    provider.cipher_suites = vec![
        rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_256_GCM_SHA384,
        rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256,
        rustls::crypto::aws_lc_rs::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
    ];
    provider
        .install_default()
        .map_err(|_| anyhow::anyhow!("workset TLS provider already initialized"))?;
    socket.set_nonblocking(true)?;
    requests.set_nonblocking(true)?;
    let executor = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let result = executor.block_on(async {
        tokio::spawn(crate::heap::dump_on_sigusr1());
        runtime::run(
            tokio::net::UnixStream::from_std(socket)?,
            tokio::net::UnixStream::from_std(requests)?,
            startup,
            factory,
        )
        .await
    });
    // An abandoned worker must not wait for a blocking executor task. No
    // one can use it now, and this standalone process exits after cleanup.
    executor.shutdown_timeout(std::time::Duration::from_millis(100));
    crate::process_tree::terminate_children();
    result
}
