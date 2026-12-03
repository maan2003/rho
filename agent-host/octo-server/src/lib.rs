//! Embedded Octo GitHub helper server.
//!
//! Rho runs this in-process on a host-owned Unix socket. GitHub tokens are
//! supplied by the agent host from its sealed RAM-only platform secret store;
//! Octo never receives them via argv/env or persists them to disk.

use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use reqwest::{Client, Url};
use tokio::net::UnixListener;

mod api;
mod error;
mod state;

use state::AppState;
pub use state::{Gate, GitAccess, TokenProvider};

/// TLS 1.3 client config for GitHub (`github.com`, `api.github.com`,
/// `uploads.github.com`), which does not yet support `X25519MLKEM768` or P-384.
/// Prefers `X25519MLKEM768` first so it upgrades automatically once GitHub
/// enables ML-KEM, without weakening the process-wide PQ-only default provider.
fn github_tls_config() -> rustls::ClientConfig {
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
    let provider = Arc::new(provider);
    let verifier = Arc::new(
        rustls_platform_verifier::Verifier::new(provider.clone())
            .expect("platform TLS verifier initializes"),
    );
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3 supported")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    tls
}

pub fn router(token_provider: TokenProvider, gate: Gate, github_api_url: Url) -> Router {
    let state = Arc::new(AppState {
        // No overall deadline: a clone or push may stream for long. A
        // GitHub that stops answering fails instead of holding the agent.
        client: Client::builder()
            .tls_backend_preconfigured(github_tls_config())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(30))
            .read_timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("static Octo HTTP client configuration is valid"),
        token_provider,
        gate,
        github_api_url,
    });

    Router::new()
        .merge(api::git::router())
        .merge(api::gh::router())
        .with_state(state)
}

pub async fn serve(listener: UnixListener, router: Router) -> Result<()> {
    axum::serve(listener, router).await?;
    Ok(())
}

/// A gate that lets everything through, for tests of everything else.
#[cfg(test)]
pub(crate) fn open_gate() -> Gate {
    Arc::new(|_, _, _| Box::pin(async { Ok(()) }))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test]
    async fn token_provider_is_used_without_persistence() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let state = AppState {
            client: Client::new(),
            token_provider: Arc::new(move || {
                seen.fetch_add(1, Ordering::Relaxed);
                Ok("ghp-test".to_owned())
            }),
            gate: open_gate(),
            github_api_url: Url::parse("https://api.github.com").unwrap(),
        };

        assert_eq!(state.get_token().await.unwrap(), "ghp-test");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
