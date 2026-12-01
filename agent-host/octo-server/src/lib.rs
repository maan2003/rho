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

pub fn router(token_provider: TokenProvider, gate: Gate, github_api_url: Url) -> Router {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let state = Arc::new(AppState {
        // No overall deadline: a clone or push may stream for long. A
        // GitHub that stops answering fails instead of holding the agent.
        client: Client::builder()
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
