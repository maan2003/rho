//! Post-quantum endpoint identity (ML-DSA-65) and key-exchange (`X25519MLKEM768`)
//! primitives for iroh endpoints.
//!
//! Every iroh endpoint's primary identity is an ML-DSA-65 keypair represented
//! canonically by its 32-byte FIPS 204 seed ([`SecretKey`]). Its public
//! [`EndpointId`] is the 32-byte `BLAKE3` digest of its ML-DSA-65
//! SubjectPublicKeyInfo. All peer-to-peer QUIC/TLS 1.3 handshakes authenticate
//! strictly with **ML-DSA-65** and establish keys strictly with
//! **`X25519MLKEM768`** (zero classical 256-bit ECC fallback).
//!
//! For interoperation with unmodified n0 relay servers and `pkarr`, an endpoint
//! derives (or accepts an explicit override for) a separate Ed25519
//! [`RelaySecretKey`] via [`SecretKey::derive_routing_key`].

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use aws_lc_rs::signature::{self, KeyPair as _, PqdsaKeyPair};
use iroh_base::{EndpointId, KeyParsingError, RelaySecretKey};
use n0_error::e;
use rand::RngExt as _;
use rustls::crypto::CryptoProvider;
use serde::{Deserialize, Serialize};
use webpki_types::{SubjectPublicKeyInfoDer, alg_id};

/// Domain separator for deriving a 32-byte [`EndpointId`] from an ML-DSA-65
/// SubjectPublicKeyInfo DER encoding.
const ID_CONTEXT: &str = "rho-iroh-mldsa65-spki-v1";

/// Domain separator for deriving a default Ed25519 relay/pkarr routing key from
/// the secret ML-DSA-65 seed. Never derived from the public [`EndpointId`].
const ROUTING_KEY_CONTEXT: &str = "rho-iroh-routing-key-from-secret-v1";

/// Derives the 32-byte [`EndpointId`] from an ML-DSA-65 SubjectPublicKeyInfo DER encoding.
pub fn endpoint_id_from_spki(spki_der: &[u8]) -> EndpointId {
    EndpointId::from_bytes(&blake3::derive_key(ID_CONTEXT, spki_der))
}

/// An ML-DSA-65 endpoint secret key, stored canonically as its 32-byte FIPS 204 seed.
#[derive(Clone)]
pub struct SecretKey {
    inner: Arc<SecretKeyInner>,
}

struct SecretKeyInner {
    seed: [u8; 32],
    id: EndpointId,
    spki: Vec<u8>,
    pkcs8: Vec<u8>,
}

impl Drop for SecretKeyInner {
    fn drop(&mut self) {
        // Zeroize key material in memory on drop.
        for byte in &mut self.seed {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        for byte in &mut self.pkcs8 {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

impl SecretKey {
    /// Generates a fresh ML-DSA-65 endpoint key from OS entropy.
    pub fn generate() -> Self {
        let seed: [u8; 32] = rand::rng().random();
        Self::from_bytes(&seed)
    }

    /// Deterministically expands a 32-byte FIPS 204 seed into an ML-DSA-65 keypair.
    pub fn from_bytes(seed: &[u8; 32]) -> Self {
        let key_pair = PqdsaKeyPair::from_seed(&signature::ML_DSA_65_SIGNING, seed)
            .expect("32-byte ML-DSA-65 seed is always valid");
        let spki: SubjectPublicKeyInfoDer<'static> =
            rustls::sign::public_key_to_spki(&alg_id::ML_DSA_65, key_pair.public_key().as_ref());
        let id = endpoint_id_from_spki(spki.as_ref());
        let pkcs8 = key_pair
            .to_pkcs8v1()
            .expect("ML-DSA-65 seed keypair serializes to PKCS#8 v1")
            .as_ref()
            .to_vec();
        Self {
            inner: Arc::new(SecretKeyInner {
                seed: *seed,
                id,
                spki: spki.to_vec(),
                pkcs8,
            }),
        }
    }

    /// Returns the canonical 32-byte FIPS 204 seed.
    pub fn to_bytes(&self) -> [u8; 32] {
        self.inner.seed
    }

    /// Returns the post-quantum [`EndpointId`] (BLAKE3 digest of this key's ML-DSA-65 SPKI).
    pub fn public(&self) -> EndpointId {
        self.inner.id
    }

    /// Returns the DER-encoded ML-DSA-65 SubjectPublicKeyInfo.
    pub fn spki(&self) -> &[u8] {
        &self.inner.spki
    }

    /// Derives the default Ed25519 relay/pkarr routing key from this secret seed.
    ///
    /// Because derivation hashes the secret seed through BLAKE3 (never the public
    /// [`EndpointId`]), even a full break of Ed25519 reveals nothing about the
    /// ML-DSA-65 identity key, while a single 32-byte seed suffices to restore
    /// both keys deterministically.
    pub fn derive_routing_key(&self) -> RelaySecretKey {
        let derived = blake3::derive_key(ROUTING_KEY_CONTEXT, &self.inner.seed);
        RelaySecretKey::from_bytes(&derived)
    }

    pub(crate) fn pkcs8(&self) -> &[u8] {
        &self.inner.pkcs8
    }
}

impl From<[u8; 32]> for SecretKey {
    fn from(value: [u8; 32]) -> Self {
        Self::from_bytes(&value)
    }
}

impl From<&[u8; 32]> for SecretKey {
    fn from(value: &[u8; 32]) -> Self {
        Self::from_bytes(value)
    }
}

impl TryFrom<&[u8]> for SecretKey {
    type Error = KeyParsingError;

    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| e!(KeyParsingError::InvalidLength))?;
        Ok(Self::from_bytes(&bytes))
    }
}

impl FromStr for SecretKey {
    type Err = KeyParsingError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = iroh_base::decode_base32_hex(s)?;
        Ok(Self::from_bytes(&bytes))
    }
}

impl Serialize for SecretKey {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.inner.seed.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SecretKey {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let seed: [u8; 32] = Deserialize::deserialize(deserializer)?;
        Ok(Self::from_bytes(&seed))
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretKey(..)")
    }
}

/// Returns a `rustls` [`CryptoProvider`] that allows **only** `X25519MLKEM768`
/// key exchange and TLS 1.3 cipher suites, with zero fallback to classical
/// 256-bit elliptic curves.
pub fn pq_only_crypto_provider() -> Arc<CryptoProvider> {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768];
    provider.cipher_suites = vec![
        rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_256_GCM_SHA384,
        rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256,
        rustls::crypto::aws_lc_rs::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
    ];
    Arc::new(provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_from_seed_and_z32_roundtrip() {
        let a = SecretKey::from_bytes(&[7; 32]);
        let b = SecretKey::from_bytes(&[7; 32]);
        assert_eq!(a.public(), b.public());
        assert_eq!(a.spki(), b.spki());
        assert_eq!(a.to_bytes(), [7; 32]);
        assert_eq!(
            a.derive_routing_key().public(),
            b.derive_routing_key().public()
        );
        let z32 = a.public().to_z32();
        assert_eq!(z32.len(), 52);
        assert_eq!(EndpointId::from_z32(&z32).unwrap(), a.public());
        assert_ne!(a.public(), SecretKey::from_bytes(&[8; 32]).public());
    }

    #[test]
    fn pq_only_provider_forbids_classical_kx_groups() {
        let provider = pq_only_crypto_provider();
        assert_eq!(provider.kx_groups.len(), 1);
        assert_eq!(
            provider.kx_groups[0].name(),
            rustls::NamedGroup::X25519MLKEM768
        );
    }

    #[tokio::test]
    async fn ml_dsa_65_and_x25519mlkem768_end_to_end_handshake() {
        use std::time::Duration;

        use crate::address_lookup::memory::MemoryLookup;
        use crate::endpoint::{Endpoint, presets};

        const ALPN: &[u8] = b"rho/pq-test/1";

        let server_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let server = Endpoint::builder(presets::N0DisableRelay)
            .secret_key(server_key.clone())
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let lookup = MemoryLookup::new();
        lookup.add_endpoint_info(server.addr());
        let client = Endpoint::builder(presets::N0DisableRelay)
            .secret_key(client_key.clone())
            .address_lookup(lookup.clone())
            .bind()
            .await
            .unwrap();

        assert_eq!(server.id(), server_key.public());
        assert_eq!(client.id(), client_key.public());

        let accept = tokio::spawn({
            let server = server.clone();
            async move {
                let incoming = server.accept().await.unwrap();
                incoming.await.unwrap()
            }
        });

        let client_conn = tokio::time::timeout(
            Duration::from_secs(10),
            client.connect(server.id(), ALPN),
        )
        .await
        .unwrap()
        .unwrap();
        let server_conn = tokio::time::timeout(Duration::from_secs(10), accept)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(client_conn.remote_id(), server_key.public());
        assert_eq!(server_conn.remote_id(), client_key.public());

        // Dialing server's transport address with the wrong ML-DSA-65 EndpointId must fail.
        let wrong_id = SecretKey::generate().public();
        let wrong_addr = iroh_base::EndpointAddr::from_parts(wrong_id, server.addr().addrs);
        let bad = tokio::time::timeout(
            Duration::from_secs(10),
            client.connect(wrong_addr, ALPN),
        )
        .await
        .unwrap();
        assert!(bad.is_err(), "wrong ML-DSA-65 EndpointId must be rejected");

        client.close().await;
        server.close().await;
    }
}
