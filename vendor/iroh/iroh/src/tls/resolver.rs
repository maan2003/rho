use std::sync::Arc;

use iroh_base::SecretKey;
use webpki_types::CertificateDer;

#[derive(Debug)]
pub(super) struct ResolveRawPublicKeyCert {
    key: Arc<rustls::sign::CertifiedKey>,
    raw_public_keys: bool,
}

impl ResolveRawPublicKeyCert {
    pub(super) fn new(secret_key: &SecretKey) -> Self {
        let client_private_key = Arc::new(IrohSecretKey::from(secret_key.clone()));
        let client_public_key = client_private_key.spki_public_key();
        let client_public_key_as_cert = CertificateDer::from(client_public_key.to_vec());

        let certified_key =
            rustls::sign::CertifiedKey::new(vec![client_public_key_as_cert], client_private_key);

        let key = Arc::new(certified_key);

        Self {
            key,
            raw_public_keys: true,
        }
    }

    /// Resolves a two-entry certificate chain `[ml_dsa_65_spki, routing_endpoint_id_32b]`
    /// signed with ML-DSA-65. Both entries are covered by the TLS 1.3 `CertificateVerify`
    /// transcript signature, binding the peer's routing locator to its ML-DSA-65 identity.
    #[cfg(feature = "tls-aws-lc-rs")]
    pub(super) fn new_pq(
        routing_secret: &SecretKey,
        pq_key: &super::pq::PqSecretKey,
        crypto_provider: &rustls::crypto::CryptoProvider,
    ) -> Self {
        let signing_key = crypto_provider
            .key_provider
            .load_private_key(webpki_types::PrivateKeyDer::Pkcs8(
                pq_key.pkcs8().to_vec().into(),
            ))
            .expect("aws-lc-rs crypto provider supports ML-DSA-65 PKCS#8 keys");
        let spki_cert = CertificateDer::from(pq_key.spki().to_vec());
        let routing_cert = CertificateDer::from(routing_secret.public().as_bytes().to_vec());
        let certified_key =
            rustls::sign::CertifiedKey::new(vec![spki_cert, routing_cert], signing_key);
        Self {
            key: Arc::new(certified_key),
            raw_public_keys: false,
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
        self.raw_public_keys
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
        self.raw_public_keys
    }
}

#[derive(Debug, Clone, derive_more::From)]
struct IrohSecretKey {
    #[from]
    key: SecretKey,
}

impl IrohSecretKey {
    fn spki_public_key(&self) -> webpki_types::SubjectPublicKeyInfoDer<'static> {
        rustls::sign::public_key_to_spki(
            &webpki_types::alg_id::ED25519,
            self.key.public().as_bytes(),
        )
    }
}
impl rustls::sign::SigningKey for IrohSecretKey {
    fn choose_scheme(
        &self,
        offered: &[rustls::SignatureScheme],
    ) -> Option<Box<dyn rustls::sign::Signer>> {
        if offered.contains(&rustls::SignatureScheme::ED25519) {
            Some(Box::new(self.clone()))
        } else {
            None
        }
    }

    fn algorithm(&self) -> rustls::SignatureAlgorithm {
        rustls::SignatureAlgorithm::ED25519
    }

    fn public_key(&self) -> Option<webpki_types::SubjectPublicKeyInfoDer<'_>> {
        Some(self.spki_public_key())
    }
}

impl rustls::sign::Signer for IrohSecretKey {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rustls::Error> {
        Ok(self.key.sign(message).to_bytes().to_vec())
    }

    fn scheme(&self) -> rustls::SignatureScheme {
        rustls::SignatureScheme::ED25519
    }
}
