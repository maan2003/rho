//! The model transports (OpenAI Responses Lite, and Gemini through
//! Antigravity) and their account/route policy.

mod accounts;
pub mod auth_cli;
pub use rho_agent::inference::config;
mod credentials;
mod gemini;
mod inference;
mod policy;
mod wiring;
pub use credentials::{CredentialSnapshot, CredentialState};
pub use wiring::worker_main;
mod responses;
mod step;

pub use accounts::{
    InferenceQuotaPoint, InferenceQuotaSeries, InferenceQuotaSummary, InferenceState, SelectedAuth,
};
pub use auth_cli::{AuthArgs, run_auth_cli};
pub use inference::{Accounts, Inference, InferenceConfig};
pub(crate) use inference::{PolicyCall, PolicyReply, PolicyRequest};
pub use responses::{
    DialRoute, InferenceAuth, InferenceRouteProbe, PromptCacheKey, QuotaUpdate, ResolvedAuth,
    ResolvedOAuth, RouteSelection,
};

/// Where a publisher's policy revisions start. Workers outlive a re-exec of
/// the agent host and ignore revisions they have passed, so each publisher
/// starts at the clock: above its predecessor, which bumps far less often
/// than once a millisecond.
fn revision_floor() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Installs the TLS 1.3-only crypto provider if nothing has yet. Any HTTP client
/// built here needs one; a host that has not installed its own can call this
/// first. Prefers post-quantum hybrid `X25519MLKEM768` first and `SECP384R1`
/// second, with TLS 1.2 disabled.
pub fn ensure_crypto_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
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
        let _ = provider.install_default();
    }
}
