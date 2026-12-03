//! Post-quantum TLS 1.3 configuration for iroh.
//!
//! Peer-to-peer QUIC/TLS 1.3 handshakes authenticate strictly with RFC 7250
//! ML-DSA-65 Raw Public Keys and establish keys strictly with
//! `X25519MLKEM768` (zero classical 256-bit ECC fallback, no 0-RTT).

use std::sync::Arc;

use noq::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use tracing::warn;

use self::resolver::ResolveRawPublicKeyCert;

pub(crate) mod misc;
pub(crate) mod name;
pub mod pq;
mod resolver;
mod verifier;

#[allow(deprecated)] // Re-export of backwards-compatibility item
pub use iroh_relay::tls::CaRootsConfig;
pub use iroh_relay::tls::CaTlsConfig;
#[cfg(with_crypto_provider)]
pub use iroh_relay::tls::default_provider;
pub use pq::{SecretKey, endpoint_id_from_spki, pq_only_crypto_provider};
pub use verifier::{ML_DSA_65_SPKI_LEN, validate_ml_dsa_65_spki};

/// Configuration for peer-to-peer QUIC/TLS 1.3.
#[derive(Debug)]
pub(crate) struct TlsConfig {
    pub(crate) secret_key: SecretKey,
    cert_resolver: Arc<ResolveRawPublicKeyCert>,
    server_verifier: Arc<verifier::ServerCertificateVerifier>,
    client_verifier: Arc<verifier::ClientCertificateVerifier>,
    crypto_provider: Arc<rustls::crypto::CryptoProvider>,
}

impl TlsConfig {
    /// Configures peer-to-peer QUIC/TLS 1.3 strictly for ML-DSA-65 raw-public-key
    /// authentication and `X25519MLKEM768` key exchange.
    pub(crate) fn new(secret_key: SecretKey) -> Self {
        let crypto_provider = pq::pq_only_crypto_provider();
        let cert_resolver = Arc::new(ResolveRawPublicKeyCert::new(&secret_key, &crypto_provider));
        Self {
            cert_resolver,
            server_verifier: Arc::new(verifier::ServerCertificateVerifier),
            client_verifier: Arc::new(verifier::ClientCertificateVerifier),
            crypto_provider,
            secret_key,
        }
    }

    /// Create a TLS client configuration.
    pub(crate) fn make_client_config(
        &self,
        keylog: bool,
    ) -> Result<QuicClientConfig, TlsConfigError> {
        let mut crypto = rustls::ClientConfig::builder_with_provider(self.crypto_provider.clone())
            .with_protocol_versions(verifier::PROTOCOL_VERSIONS)?
            .dangerous()
            .with_custom_certificate_verifier(self.server_verifier.clone())
            .with_client_cert_resolver(self.cert_resolver.clone());

        // Disable session resumption / 0-RTT so every connection performs a fresh
        // X25519MLKEM768 + ML-DSA-65 mutual handshake.
        crypto.resumption = rustls::client::Resumption::disabled();
        crypto.enable_early_data = false;

        // The synthetic server name is used locally to select the expected endpoint ID.
        // Iroh servers do not use SNI, so do not disclose the endpoint ID in ClientHello.
        crypto.enable_sni = false;

        if keylog {
            warn!("enabling SSLKEYLOGFILE for TLS pre-master keys");
            crypto.key_log = Arc::new(rustls::KeyLogFile::new());
        }

        let quic = QuicClientConfig::try_from(crypto)?;
        Ok(quic)
    }

    /// Create a TLS server configuration.
    pub(crate) fn make_server_config(
        &self,
        keylog: bool,
    ) -> Result<QuicServerConfig, TlsConfigError> {
        let crypto = self.make_server_rustls_config(keylog)?;
        let quic = QuicServerConfig::try_from(crypto)?;
        Ok(quic)
    }

    fn make_server_rustls_config(
        &self,
        keylog: bool,
    ) -> Result<rustls::ServerConfig, TlsConfigError> {
        let mut crypto = rustls::ServerConfig::builder_with_provider(self.crypto_provider.clone())
            .with_protocol_versions(verifier::PROTOCOL_VERSIONS)?
            .with_client_cert_verifier(self.client_verifier.clone())
            .with_cert_resolver(self.cert_resolver.clone());
        if keylog {
            warn!("enabling SSLKEYLOGFILE for TLS pre-master keys");
            crypto.key_log = Arc::new(rustls::KeyLogFile::new());
        }

        // Disable session resumption and 0-RTT so every connection performs a
        // fresh X25519MLKEM768 + ML-DSA-65 mutual handshake.
        crypto.send_tls13_tickets = 0;
        crypto.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        crypto.max_early_data_size = 0;
        Ok(crypto)
    }
}

#[allow(missing_docs)]
#[n0_error::stack_error(derive, add_meta, from_sources)]
#[non_exhaustive]
pub enum TlsConfigError {
    #[error(
        "The configured crypto provider is missing support for TLS13_AES_128_GCM_SHA256, which is required for QUIC initial packets."
    )]
    CryptoProviderNoInitialCipherSuite {
        #[error(std_err)]
        source: noq::crypto::rustls::NoInitialCipherSuite,
    },
    #[error("The configured crypto provider is incompatible with iroh and QUIC encryption")]
    CryptoProviderIncompatible {
        #[error(std_err)]
        source: rustls::Error,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_config_disables_resumption_and_tickets() {
        let tls = TlsConfig::new(SecretKey::from_bytes(&[9; 32]));
        let server = tls.make_server_rustls_config(false).unwrap();
        assert_eq!(server.send_tls13_tickets, 0);
        assert_eq!(server.max_early_data_size, 0);
        assert!(!server.session_storage.can_cache());
        assert!(!server.session_storage.put(vec![1, 2, 3], vec![4, 5, 6]));
        assert!(server.session_storage.get(&[1, 2, 3]).is_none());
    }
}
