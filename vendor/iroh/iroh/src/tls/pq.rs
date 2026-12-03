//! Post-quantum TLS 1.3 identity (ML-DSA-65) and key-exchange (`X25519MLKEM768`)
//! primitives for iroh endpoints.
//!
//! When an endpoint configures a [`PqSecretKey`], peer-to-peer QUIC/TLS 1.3
//! handshakes authenticate strictly with **ML-DSA-65** and establish keys
//! strictly with **`X25519MLKEM768`** (zero classical 256-bit ECC fallback).
//! Meanwhile the endpoint's Ed25519 `SecretKey` continues to serve as its
//! routing locator for relays and address lookup.

use std::fmt;
use std::fmt::Write as _;
use std::str::FromStr;
use std::sync::Arc;

use aws_lc_rs::signature::{self, KeyPair as _, PqdsaKeyPair};
use rand::RngExt as _;
use rustls::crypto::CryptoProvider;
use webpki_types::{SubjectPublicKeyInfoDer, alg_id};

/// Domain separator for deriving a 32-byte [`PqIdentityId`] from an ML-DSA-65
/// SubjectPublicKeyInfo DER encoding.
const ID_CONTEXT: &str = "rho-iroh-mldsa65-spki-v1";

/// z-base-32 alphabet (identical to pkarr / iroh `EndpointId::to_z32`).
const Z32: &[u8; 32] = b"ybndrfg8ejkmcpqxot1uwisza345h769";
const Z32_LEN: usize = 52;

/// Self-certifying 32-byte identity of an ML-DSA-65 TLS endpoint:
/// `BLAKE3::derive_key("rho-iroh-mldsa65-spki-v1", spki_der)`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PqIdentityId([u8; 32]);

impl PqIdentityId {
    /// Derives the 32-byte identity from an ML-DSA-65 SPKI DER encoding.
    pub fn from_spki(spki_der: &[u8]) -> Self {
        Self(blake3::derive_key(ID_CONTEXT, spki_der))
    }

    /// Constructs an identity from its raw 32 bytes.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Returns the raw 32 bytes of this identity.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Encodes as 52 z-base-32 characters (matching `EndpointId::to_z32`).
    pub fn to_z32(&self) -> String {
        let mut out = String::with_capacity(Z32_LEN);
        let (mut bits, mut held) = (0u32, 0u32);
        for byte in self.0 {
            bits = (bits << 8) | u32::from(byte);
            held += 8;
            while held >= 5 {
                held -= 5;
                let _ = out.write_char(char::from(Z32[((bits >> held) & 31) as usize]));
            }
        }
        if held > 0 {
            let _ = out.write_char(char::from(Z32[((bits << (5 - held)) & 31) as usize]));
        }
        out
    }

    /// Decodes a 52-character z-base-32 identity.
    pub fn from_z32(text: &str) -> Result<Self, PqIdentityParseError> {
        if text.len() != Z32_LEN {
            return Err(PqIdentityParseError);
        }
        let mut out = [0u8; 32];
        let (mut bits, mut held, mut at) = (0u32, 0u32, 0usize);
        for symbol in text.bytes() {
            let value = Z32
                .iter()
                .position(|&z| z == symbol)
                .ok_or(PqIdentityParseError)?;
            bits = (bits << 5) | value as u32;
            held += 5;
            if held >= 8 {
                held -= 8;
                out[at] = (bits >> held) as u8;
                at += 1;
            }
        }
        if bits & ((1 << held) - 1) != 0 {
            return Err(PqIdentityParseError);
        }
        Ok(Self(out))
    }

    /// Short human-readable prefix (first 10 z-base-32 characters).
    pub fn fmt_short(&self) -> String {
        self.to_z32()[..10].to_owned()
    }
}

impl fmt::Debug for PqIdentityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PqIdentityId({})", self.fmt_short())
    }
}

impl fmt::Display for PqIdentityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_z32())
    }
}

impl FromStr for PqIdentityId {
    type Err = PqIdentityParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_z32(s)
    }
}

/// Invalid z-base-32 [`PqIdentityId`] text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PqIdentityParseError;

impl fmt::Display for PqIdentityParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid ML-DSA-65 identity id (expected 52 z-base-32 symbols)")
    }
}

impl std::error::Error for PqIdentityParseError {}

/// An ML-DSA-65 TLS identity key, stored canonically as its 32-byte FIPS 204 seed.
#[derive(Clone)]
pub struct PqSecretKey {
    inner: Arc<PqSecretKeyInner>,
}

struct PqSecretKeyInner {
    seed: [u8; 32],
    id: PqIdentityId,
    spki: Vec<u8>,
    pkcs8: Vec<u8>,
}

impl PqSecretKey {
    /// Generates a fresh ML-DSA-65 identity key from OS entropy.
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
        let id = PqIdentityId::from_spki(spki.as_ref());
        let pkcs8 = key_pair
            .to_pkcs8v1()
            .expect("ML-DSA-65 seed keypair serializes to PKCS#8 v1")
            .as_ref()
            .to_vec();
        Self {
            inner: Arc::new(PqSecretKeyInner {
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

    /// Returns the self-certifying 32-byte identity hash of this key's SPKI.
    pub fn id(&self) -> PqIdentityId {
        self.inner.id
    }

    /// Returns the DER-encoded ML-DSA-65 SubjectPublicKeyInfo.
    pub fn spki(&self) -> &[u8] {
        &self.inner.spki
    }

    pub(crate) fn pkcs8(&self) -> &[u8] {
        &self.inner.pkcs8
    }
}

impl fmt::Debug for PqSecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PqSecretKey({})", self.inner.id.fmt_short())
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
        let a = PqSecretKey::from_bytes(&[7; 32]);
        let b = PqSecretKey::from_bytes(&[7; 32]);
        assert_eq!(a.id(), b.id());
        assert_eq!(a.spki(), b.spki());
        assert_eq!(a.to_bytes(), [7; 32]);
        let z32 = a.id().to_z32();
        assert_eq!(z32.len(), 52);
        assert_eq!(PqIdentityId::from_z32(&z32).unwrap(), a.id());
        assert_ne!(a.id(), PqSecretKey::from_bytes(&[8; 32]).id());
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
        use crate::endpoint::{ConnectOptions, Endpoint, presets};

        const ALPN: &[u8] = b"rho/pq-test/1";

        let server_pq = PqSecretKey::generate();
        let client_pq = PqSecretKey::generate();
        let server = Endpoint::builder(presets::N0DisableRelay)
            .pq_identity_key(server_pq.clone())
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let lookup = MemoryLookup::new();
        lookup.add_endpoint_info(server.addr());
        let client = Endpoint::builder(presets::N0DisableRelay)
            .pq_identity_key(client_pq.clone())
            .address_lookup(lookup.clone())
            .bind()
            .await
            .unwrap();

        assert_eq!(server.pq_id(), Some(server_pq.id()));
        assert_eq!(client.pq_id(), Some(client_pq.id()));

        // Missing expected_pq_id must fail before dialing.
        assert!(
            client
                .connect_with_opts(server.id(), ALPN, ConnectOptions::new())
                .await
                .is_err()
        );

        let accept = tokio::spawn({
            let server = server.clone();
            async move {
                let incoming = server.accept().await.unwrap();
                incoming.await.unwrap()
            }
        });

        let client_conn = tokio::time::timeout(
            Duration::from_secs(10),
            client
                .connect_with_opts(
                    server.id(),
                    ALPN,
                    ConnectOptions::new().with_expected_pq_id(server_pq.id()),
                )
                .await
                .unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
        let server_conn = tokio::time::timeout(Duration::from_secs(10), accept)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(client_conn.remote_pq_id(), Some(server_pq.id()));
        assert_eq!(client_conn.remote_id(), server.id());
        assert_eq!(server_conn.remote_pq_id(), Some(client_pq.id()));
        assert_eq!(server_conn.remote_id(), client.id());

        // Wrong expected_pq_id must fail TLS verification.
        let wrong_pq = PqSecretKey::generate().id();
        let accept_wrong = tokio::spawn({
            let server = server.clone();
            async move {
                if let Some(incoming) = server.accept().await {
                    let _ = incoming.await;
                }
            }
        });
        let wrong = client
            .connect_with_opts(
                server.id(),
                ALPN,
                ConnectOptions::new().with_expected_pq_id(wrong_pq),
            )
            .await
            .unwrap()
            .await;
        assert!(wrong.is_err(), "wrong ML-DSA-65 identity must be rejected");
        accept_wrong.abort();

        // A legacy Ed25519-only client must fail to handshake with a PQ server.
        let legacy_client = Endpoint::builder(presets::N0DisableRelay)
            .address_lookup(lookup)
            .bind()
            .await
            .unwrap();
        let accept_legacy = tokio::spawn({
            let server = server.clone();
            async move {
                if let Some(incoming) = server.accept().await {
                    let _ = incoming.await;
                }
            }
        });
        let legacy = tokio::time::timeout(
            Duration::from_secs(5),
            legacy_client.connect(server.id(), ALPN),
        )
        .await;
        assert!(
            matches!(legacy, Ok(Err(_)) | Err(_)),
            "legacy Ed25519 client must not connect to ML-DSA-65 server"
        );
        accept_legacy.abort();

        client.close().await;
        legacy_client.close().await;
        server.close().await;
    }
}
