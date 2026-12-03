//! TLS configuration for iroh.
//!
//! Currently there is one mechanism available:
//! - Raw Public Keys, using the TLS extension described in [RFC 7250]
//!
//! [RFC 7250]: https://datatracker.ietf.org/doc/html/rfc7250

use std::sync::Arc;

use iroh_base::SecretKey;
use noq::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use tracing::warn;

use self::resolver::ResolveRawPublicKeyCert;

pub(crate) mod misc;
pub(crate) mod name;
#[cfg(feature = "tls-aws-lc-rs")]
pub mod pq;
mod resolver;
mod verifier;

#[allow(deprecated)] // Re-export of backwards-compatibility item
pub use iroh_relay::tls::CaRootsConfig;
pub use iroh_relay::tls::CaTlsConfig;
#[cfg(with_crypto_provider)]
pub use iroh_relay::tls::default_provider;
#[cfg(feature = "tls-aws-lc-rs")]
pub use pq::{PqIdentityId, PqIdentityParseError, PqSecretKey, pq_only_crypto_provider};

/// Maximum amount of TLS tickets we will cache (by default) for 0-RTT connection
/// establishment.
///
/// 8 tickets per remote endpoint, 32 different endpoints would max out the required storage:
/// ~200 bytes per session + certificates (which are ~387 bytes)
/// So 8 * 32 * (200 + 387) = 150.272 bytes, assuming pointers to certificates
/// are never aliased pointers (they're Arc'ed).
/// I think 150KB is an acceptable default upper limit for such a cache.
pub(crate) const DEFAULT_MAX_TLS_TICKETS: usize = 8 * 32;

/// Configuration for TLS.
///
/// The main point of this struct is to keep state that should be kept the same
/// over multiple TLS sessions the same.
/// E.g. the `server_verifier` and `client_verifier` Arc pointers are checked to be
/// the same between different TLS session calls with 0-RTT data in rustls.
/// This makes sure that's the case.
#[derive(Debug)]
pub(crate) struct TlsConfig {
    pub(crate) secret_key: SecretKey,
    #[cfg(feature = "tls-aws-lc-rs")]
    pub(crate) pq_key: Option<pq::PqSecretKey>,
    cert_resolver: Arc<ResolveRawPublicKeyCert>,
    server_verifier: Arc<verifier::ServerCertificateVerifier>,
    client_verifier: Arc<verifier::ClientCertificateVerifier>,
    session_store: Arc<dyn rustls::client::ClientSessionStore>,
    crypto_provider: Arc<rustls::crypto::CryptoProvider>,
}

impl TlsConfig {
    pub(crate) fn new(
        secret_key: SecretKey,
        max_tls_tickets: usize,
        crypto_provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Self {
        Self {
            cert_resolver: Arc::new(ResolveRawPublicKeyCert::new(&secret_key)),
            server_verifier: Arc::new(verifier::ServerCertificateVerifier::Ed25519),
            client_verifier: Arc::new(verifier::ClientCertificateVerifier::Ed25519),
            session_store: Arc::new(rustls::client::ClientSessionMemoryCache::new(
                max_tls_tickets,
            )),
            crypto_provider,
            secret_key,
            #[cfg(feature = "tls-aws-lc-rs")]
            pq_key: None,
        }
    }

    /// Configures peer-to-peer QUIC/TLS 1.3 strictly for ML-DSA-65 authentication
    /// and `X25519MLKEM768` key exchange (zero fallback to classical 256-bit ECC).
    #[cfg(feature = "tls-aws-lc-rs")]
    pub(crate) fn new_pq(
        secret_key: SecretKey,
        pq_key: pq::PqSecretKey,
        max_tls_tickets: usize,
    ) -> Self {
        let crypto_provider = pq::pq_only_crypto_provider();
        let cert_resolver = Arc::new(ResolveRawPublicKeyCert::new_pq(
            &secret_key,
            &pq_key,
            &crypto_provider,
        ));
        Self {
            cert_resolver,
            server_verifier: Arc::new(verifier::ServerCertificateVerifier::MlDsa65),
            client_verifier: Arc::new(verifier::ClientCertificateVerifier::MlDsa65),
            session_store: Arc::new(rustls::client::ClientSessionMemoryCache::new(
                max_tls_tickets,
            )),
            crypto_provider,
            secret_key,
            pq_key: Some(pq_key),
        }
    }

    #[cfg(feature = "tls-aws-lc-rs")]
    fn is_pq(&self) -> bool {
        self.pq_key.is_some()
    }

    #[cfg(not(feature = "tls-aws-lc-rs"))]
    fn is_pq(&self) -> bool {
        false
    }

    /// Create a TLS client configuration.
    ///
    /// If *keylog* is `true` this will enable logging of the pre-master key to the file in the
    /// `SSLKEYLOGFILE` environment variable.  This can be used to inspect the traffic for
    /// debugging purposes.
    pub(crate) fn make_client_config(
        &self,
        keylog: bool,
    ) -> Result<QuicClientConfig, TlsConfigError> {
        let mut crypto = rustls::ClientConfig::builder_with_provider(self.crypto_provider.clone())
            .with_protocol_versions(verifier::PROTOCOL_VERSIONS)?
            .dangerous()
            .with_custom_certificate_verifier(self.server_verifier.clone())
            .with_client_cert_resolver(self.cert_resolver.clone());

        // Disable session resumption / 0-RTT for PQ endpoints so every connection
        // performs a fresh X25519MLKEM768 + ML-DSA-65 mutual handshake.
        if self.is_pq() {
            crypto.resumption = rustls::client::Resumption::disabled();
            crypto.enable_early_data = false;
        } else {
            // TODO: enable/disable 0-RTT/storing tickets
            crypto.resumption = rustls::client::Resumption::store(self.session_store.clone());
            crypto.enable_early_data = true;
        }

        // The synthetic server name is used locally to select the expected endpoint ID
        // and to partition the session cache. Iroh servers do not use SNI, so do not
        // disclose the endpoint ID in the ClientHello.
        crypto.enable_sni = false;

        if keylog {
            warn!("enabling SSLKEYLOGFILE for TLS pre-master keys");
            crypto.key_log = Arc::new(rustls::KeyLogFile::new());
        }

        let quic = QuicClientConfig::try_from(crypto)?;
        Ok(quic)
    }

    /// Create a TLS server configuration.
    ///
    /// If *keylog* is `true` this will enable logging of the pre-master key to the file in the
    /// `SSLKEYLOGFILE` environment variable.  This can be used to inspect the traffic for
    /// debugging purposes.
    pub(crate) fn make_server_config(
        &self,
        keylog: bool,
    ) -> Result<QuicServerConfig, TlsConfigError> {
        let mut crypto = rustls::ServerConfig::builder_with_provider(self.crypto_provider.clone())
            .with_protocol_versions(verifier::PROTOCOL_VERSIONS)?
            .with_client_cert_verifier(self.client_verifier.clone())
            .with_cert_resolver(self.cert_resolver.clone());
        if keylog {
            warn!("enabling SSLKEYLOGFILE for TLS pre-master keys");
            crypto.key_log = Arc::new(rustls::KeyLogFile::new());
        }

        // must be u32::MAX or 0 (the default). Any other value panics with QUIC
        // This is specified in RFC 9001: https://www.rfc-editor.org/rfc/rfc9001#section-4.6.1
        crypto.max_early_data_size = if self.is_pq() { 0 } else { u32::MAX };
        let quic = QuicServerConfig::try_from(crypto)?;
        Ok(quic)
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
