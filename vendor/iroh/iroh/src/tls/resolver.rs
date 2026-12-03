use std::sync::Arc;

use webpki_types::CertificateDer;

use super::pq::SecretKey;

/// Resolves an endpoint's ML-DSA-65 raw public key (RFC 7250 SPKI) for TLS 1.3.
#[derive(Debug)]
pub(super) struct ResolveRawPublicKeyCert {
    key: Arc<rustls::sign::CertifiedKey>,
}

impl ResolveRawPublicKeyCert {
    pub(super) fn new(
        secret_key: &SecretKey,
        crypto_provider: &rustls::crypto::CryptoProvider,
    ) -> Self {
        let signing_key = crypto_provider
            .key_provider
            .load_private_key(webpki_types::PrivateKeyDer::Pkcs8(
                secret_key.pkcs8().to_vec().into(),
            ))
            .expect("aws-lc-rs crypto provider supports ML-DSA-65 PKCS#8 keys");
        let spki_cert = CertificateDer::from(secret_key.spki().to_vec());
        let certified_key = rustls::sign::CertifiedKey::new(vec![spki_cert], signing_key);
        Self {
            key: Arc::new(certified_key),
        }
    }
}

impl rustls::client::ResolvesClientCert for ResolveRawPublicKeyCert {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        _sigschemes: &[rustls::SignatureScheme],
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(Arc::clone(&self.key))
    }

    fn only_raw_public_keys(&self) -> bool {
        true
    }

    fn has_certs(&self) -> bool {
        true
    }
}

impl rustls::server::ResolvesServerCert for ResolveRawPublicKeyCert {
    fn resolve(
        &self,
        _client_hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(Arc::clone(&self.key))
    }

    fn only_raw_public_keys(&self) -> bool {
        true
    }
}
