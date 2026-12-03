//! Cryptographic key and identifier handling for `iroh`.
//!
//! An endpoint's primary identity is [`EndpointId`]: a 32-byte post-quantum
//! identity derived from an ML-DSA-65 SubjectPublicKeyInfo (`BLAKE3`).
//!
//! Legacy Ed25519 keys ([`RelayId`], [`RelaySecretKey`], [`RelaySignature`])
//! exist solely for interoperating with unmodified n0 relay servers and
//! `pkarr` (`dns.iroh.link`) address lookup.

use std::{
    borrow::Borrow,
    cmp::{Ord, PartialOrd},
    fmt::{self, Debug, Display},
    hash::Hash,
    ops::Deref,
    str::FromStr,
};

use curve25519_dalek::edwards::CompressedEdwardsY;
use data_encoding::Encoding;
use data_encoding_macro::new_encoding;
use ed25519_dalek::{SigningKey, VerifyingKey};
use n0_error::{e, ensure, stack_error};
use serde::{Deserialize, Serialize, de, ser};

/// z-base-32 encoding as used by [pkarr](https://pkarr.org) and iroh identity links.
const Z_BASE_32: Encoding = new_encoding! {
    symbols: "ybndrfg8ejkmcpqxot1uwisza345h769",
};

/// The primary identifier for an endpoint in the iroh network.
///
/// Each endpoint is identified by a 32-byte digest of its ML-DSA-65 public key
/// (`BLAKE3::derive_key("rho-iroh-mldsa65-spki-v1", spki_der)`). All peer-to-peer
/// QUIC/TLS 1.3 traffic authenticates strictly against this identity.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct EndpointId([u8; 32]);

impl Borrow<[u8; 32]> for EndpointId {
    fn borrow(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Deref for EndpointId {
    type Target = [u8; 32];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Serialize for EndpointId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if serializer.is_human_readable() {
            serializer.serialize_str(&self.to_string())
        } else {
            self.0.serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for EndpointId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if deserializer.is_human_readable() {
            let s = String::deserialize(deserializer)?;
            Self::from_str(&s).map_err(serde::de::Error::custom)
        } else {
            let data: [u8; 32] = serde::Deserialize::deserialize(deserializer)?;
            Ok(Self(data))
        }
    }
}

impl EndpointId {
    /// The length of an [`EndpointId`], in bytes.
    pub const LENGTH: usize = 32;

    /// Get this endpoint ID as a byte array.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Construct an [`EndpointId`] from its raw 32 bytes.
    pub const fn from_bytes(bytes: &[u8; 32]) -> Self {
        Self(*bytes)
    }

    /// Convert to a hex string limited to the first 5 bytes for a friendly string
    /// representation of the endpoint ID.
    pub fn fmt_short(&self) -> impl Display + Copy + 'static {
        KeyShort(
            self.0[0..5]
                .try_into()
                .expect("slice with incorrect length"),
        )
    }

    /// Encodes this ID in [z-base-32](https://philzimmermann.com/docs/human-oriented-base-32-encoding.txt).
    pub fn to_z32(&self) -> String {
        Z_BASE_32.encode(&self.0)
    }

    /// Parses an ID from its [z-base-32](https://philzimmermann.com/docs/human-oriented-base-32-encoding.txt) encoding.
    pub fn from_z32(s: &str) -> Result<Self, KeyParsingError> {
        let bytes = Z_BASE_32
            .decode(s.as_bytes())
            .map_err(|_| e!(KeyParsingError::FailedToDecodeBase32))?;
        Self::try_from(bytes.as_slice())
    }
}

impl From<[u8; 32]> for EndpointId {
    #[inline]
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl From<&[u8; 32]> for EndpointId {
    #[inline]
    fn from(bytes: &[u8; 32]) -> Self {
        Self(*bytes)
    }
}

impl TryFrom<&[u8]> for EndpointId {
    type Error = KeyParsingError;

    #[inline]
    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| e!(KeyParsingError::InvalidLength))?;
        Ok(Self(bytes))
    }
}

impl AsRef<[u8]> for EndpointId {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Debug for EndpointId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "EndpointId({})",
            data_encoding::HEXLOWER.encode(&self.0)
        )
    }
}

impl Display for EndpointId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", data_encoding::HEXLOWER.encode(&self.0))
    }
}

/// Parses an [`EndpointId`] from its hex or base32 encoding.
///
/// [`Display`] produces the hex encoding.
impl FromStr for EndpointId {
    type Err = KeyParsingError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = decode_base32_hex(s)?;
        Ok(Self(bytes))
    }
}

/// An Ed25519 relay/pkarr routing public key.
///
/// Used solely for addressing slots on unmodified n0 relay servers and resolving
/// `_iroh.<z32>.dns.iroh.link` pkarr records. Never used for peer-to-peer TLS
/// authentication.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct RelayId(CompressedEdwardsY);

/// Alias for [`RelayId`] when performing Ed25519 relay/pkarr signature verification.
pub type RelayPublicKey = RelayId;

impl Borrow<[u8; 32]> for RelayId {
    fn borrow(&self) -> &[u8; 32] {
        self.as_bytes()
    }
}

impl Deref for RelayId {
    type Target = [u8; 32];

    fn deref(&self) -> &Self::Target {
        self.as_bytes()
    }
}

impl PartialOrd for RelayId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RelayId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.as_bytes().cmp(other.0.as_bytes())
    }
}

impl Hash for RelayId {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl Serialize for RelayId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if serializer.is_human_readable() {
            serializer.serialize_str(&self.to_string())
        } else {
            self.0.as_bytes().serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for RelayId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if deserializer.is_human_readable() {
            let s = String::deserialize(deserializer)?;
            Self::from_str(&s).map_err(serde::de::Error::custom)
        } else {
            let data: [u8; 32] = serde::Deserialize::deserialize(deserializer)?;
            Self::try_from(data.as_ref()).map_err(serde::de::Error::custom)
        }
    }
}

impl RelayId {
    /// The length of an ed25519 `RelayId`, in bytes.
    pub const LENGTH: usize = ed25519_dalek::PUBLIC_KEY_LENGTH;

    /// Get this public key as a byte array.
    pub fn as_bytes(&self) -> &[u8; 32] {
        self.0.as_bytes()
    }

    /// Construct a [`RelayId`] from a slice of bytes.
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self, KeyParsingError> {
        let key =
            VerifyingKey::from_bytes(bytes).map_err(|_| e!(KeyParsingError::InvalidKeyData))?;
        let y = CompressedEdwardsY(key.to_bytes());
        Ok(Self(y))
    }

    /// Verify an Ed25519 signature on a message with this relay public key.
    pub fn verify(&self, message: &[u8], signature: &RelaySignature) -> Result<(), SignatureError> {
        self.as_verifying_key()
            .verify_strict(message, &signature.0)
            .map_err(|_| SignatureError::new())
    }

    /// Convert to a hex string limited to the first 5 bytes for a friendly string
    /// representation of the key.
    pub fn fmt_short(&self) -> impl Display + Copy + 'static {
        KeyShort(
            self.0.as_bytes()[0..5]
                .try_into()
                .expect("slice with incorrect length"),
        )
    }

    /// Needed for internal conversions, not part of the stable API.
    #[doc(hidden)]
    pub fn as_verifying_key(&self) -> VerifyingKey {
        VerifyingKey::from_bytes(self.0.as_bytes()).expect("already verified")
    }

    /// Needed for internal conversions, not part of the stable API.
    #[doc(hidden)]
    pub fn from_verifying_key(key: VerifyingKey) -> Self {
        Self(CompressedEdwardsY(key.to_bytes()))
    }

    /// Encodes this key in [z-base-32](https://philzimmermann.com/docs/human-oriented-base-32-encoding.txt),
    /// the encoding used by [pkarr](https://pkarr.org) domain names.
    pub fn to_z32(&self) -> String {
        Z_BASE_32.encode(self.as_bytes())
    }

    /// Parses a key from its [z-base-32](https://philzimmermann.com/docs/human-oriented-base-32-encoding.txt) encoding.
    pub fn from_z32(s: &str) -> Result<Self, KeyParsingError> {
        let bytes = Z_BASE_32
            .decode(s.as_bytes())
            .map_err(|_| e!(KeyParsingError::FailedToDecodeBase32))?;
        Self::try_from(bytes.as_slice())
    }
}

#[derive(Copy, Clone)]
struct KeyShort([u8; 5]);

impl Display for KeyShort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        data_encoding::HEXLOWER.encode_write(&self.0, f)
    }
}

impl TryFrom<&[u8]> for RelayId {
    type Error = KeyParsingError;

    #[inline]
    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        let vk = VerifyingKey::try_from(bytes).map_err(|_| e!(KeyParsingError::InvalidKeyData))?;
        Ok(Self(CompressedEdwardsY(vk.to_bytes())))
    }
}

impl TryFrom<&[u8; 32]> for RelayId {
    type Error = KeyParsingError;

    #[inline]
    fn try_from(bytes: &[u8; 32]) -> Result<Self, Self::Error> {
        Self::from_bytes(bytes)
    }
}

impl AsRef<[u8]> for RelayId {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl Debug for RelayId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "RelayId({})",
            data_encoding::HEXLOWER.encode(self.as_bytes())
        )
    }
}

impl Display for RelayId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", data_encoding::HEXLOWER.encode(self.as_bytes()))
    }
}

/// Error returned when parsing a key or endpoint identifier.
#[stack_error(derive, add_meta, from_sources, std_sources)]
#[allow(missing_docs)]
#[non_exhaustive]
pub enum KeyParsingError {
    /// The input string could not be decoded as hex.
    #[error("failed to decode hex string")]
    FailedToDecodeHex,
    /// The input string could not be decoded as base32.
    #[error("failed to decode base32 string")]
    FailedToDecodeBase32,
    /// The input has invalid length.
    #[error("invalid length")]
    InvalidLength,
    /// The decoded data is not a valid Ed25519 relay public key.
    #[error("data is not a valid public key")]
    InvalidKeyData,
}

/// Parses a [`RelayId`] from its hex or base32 encoding.
///
/// [`Display`] produces the hex encoding.
impl FromStr for RelayId {
    type Err = KeyParsingError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = decode_base32_hex(s)?;
        Self::from_bytes(&bytes)
    }
}

/// An Ed25519 secret key used solely for n0 relay registration and pkarr publishing.
#[derive(Clone, zeroize::ZeroizeOnDrop)]
pub struct RelaySecretKey(SigningKey);

impl Debug for RelaySecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RelaySecretKey(..)")
    }
}

impl FromStr for RelaySecretKey {
    type Err = KeyParsingError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = decode_base32_hex(s)?;
        Ok(RelaySecretKey::from(bytes))
    }
}

impl Serialize for RelaySecretKey {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RelaySecretKey {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let secret = SigningKey::deserialize(deserializer)?;
        Ok(Self(secret))
    }
}

impl RelaySecretKey {
    /// The Ed25519 relay public key of this [`RelaySecretKey`].
    pub fn public(&self) -> RelayId {
        let key = self.0.verifying_key().to_bytes();
        RelayId(CompressedEdwardsY(key))
    }

    /// Generate a new [`RelaySecretKey`] with a randomness generator.
    pub fn generate() -> Self {
        Self::from_bytes(&rand::random())
    }

    /// Sign the given message and return an Ed25519 signature for relay/pkarr protocols.
    pub fn sign(&self, msg: &[u8]) -> RelaySignature {
        use ed25519_dalek::Signer;

        let sig = self.0.sign(msg);
        RelaySignature(sig)
    }

    /// Convert this to the bytes representing the secret part.
    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    /// Create a relay secret key from its byte representation.
    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        let secret = SigningKey::from_bytes(bytes);
        Self(secret)
    }

    /// Needed for internal conversions, not part of the stable API.
    #[doc(hidden)]
    pub fn as_signing_key(&self) -> &SigningKey {
        &self.0
    }
}

impl From<[u8; 32]> for RelaySecretKey {
    fn from(value: [u8; 32]) -> Self {
        Self::from_bytes(&value)
    }
}

impl From<&[u8; 32]> for RelaySecretKey {
    fn from(value: &[u8; 32]) -> Self {
        Self::from_bytes(value)
    }
}

impl TryFrom<&[u8]> for RelaySecretKey {
    type Error = KeyParsingError;

    #[inline]
    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| e!(KeyParsingError::InvalidLength))?;
        let secret = SigningKey::from_bytes(&bytes);
        Ok(Self(secret))
    }
}

/// Ed25519 signature used by relay handshake and pkarr records.
#[derive(Copy, Clone, Eq, PartialEq)]
pub struct RelaySignature(ed25519_dalek::Signature);

impl Serialize for RelaySignature {
    fn serialize<S: ser::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use ser::SerializeTuple;

        let mut seq = serializer.serialize_tuple(RelaySignature::LENGTH)?;

        for byte in self.to_bytes() {
            seq.serialize_element(&byte)?;
        }

        seq.end()
    }
}

impl<'de> Deserialize<'de> for RelaySignature {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ByteArrayVisitor;

        impl<'de> de::Visitor<'de> for ByteArrayVisitor {
            type Value = [u8; RelaySignature::LENGTH];

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("bytestring of length 64")
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<[u8; RelaySignature::LENGTH], A::Error>
            where
                A: de::SeqAccess<'de>,
            {
                use de::Error;
                let mut arr = [0u8; RelaySignature::LENGTH];

                for (i, byte) in arr.iter_mut().enumerate() {
                    *byte = seq
                        .next_element()?
                        .ok_or_else(|| Error::invalid_length(i, &self))?;
                }

                Ok(arr)
            }
        }

        deserializer
            .deserialize_tuple(RelaySignature::LENGTH, ByteArrayVisitor)
            .map(|b| RelaySignature::from_bytes(&b))
    }
}

impl Debug for RelaySignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl Display for RelaySignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Error generated when failed to parse an Ed25519 relay signature.
#[stack_error(derive, add_meta)]
#[error("Could not parse ed25519 signature")]
pub struct SignatureParsingError;

impl TryFrom<&[u8]> for RelaySignature {
    type Error = SignatureParsingError;

    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        let signature =
            ed25519_dalek::Signature::from_slice(bytes).map_err(|_| e!(SignatureParsingError))?;
        Ok(Self(signature))
    }
}

impl RelaySignature {
    /// The length of an ed25519 `RelaySignature`, in bytes.
    pub const LENGTH: usize = ed25519_dalek::Signature::BYTE_SIZE;

    /// Return the inner byte array.
    pub fn to_bytes(&self) -> [u8; Self::LENGTH] {
        self.0.to_bytes()
    }

    /// Parse an Ed25519 signature from a byte slice.
    pub fn from_bytes(bytes: &[u8; Self::LENGTH]) -> Self {
        Self(ed25519_dalek::Signature::from_bytes(bytes))
    }
}

/// Verification of a signature failed.
#[stack_error(derive, add_meta)]
#[error("Invalid signature")]
pub struct SignatureError {}

/// Decodes a 32-byte key or identifier from lowercase hex or RFC 4648 base32.
#[doc(hidden)]
pub fn decode_base32_hex(s: &str) -> Result<[u8; 32], KeyParsingError> {
    let mut bytes = [0u8; 32];

    let len = if s.len() == EndpointId::LENGTH * 2 {
        data_encoding::HEXLOWER
            .decode_mut(s.as_bytes(), &mut bytes)
            .map_err(|_| e!(KeyParsingError::FailedToDecodeHex))?
    } else {
        let input = s.to_ascii_uppercase();
        let input = input.as_bytes();
        ensure!(
            data_encoding::BASE32_NOPAD.decode_len(input.len()) == Ok(bytes.len()),
            KeyParsingError::InvalidLength
        );
        data_encoding::BASE32_NOPAD
            .decode_mut(input, &mut bytes)
            .map_err(|_| e!(KeyParsingError::FailedToDecodeBase32))?
    };
    ensure!(len == EndpointId::LENGTH, KeyParsingError::InvalidLength);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use data_encoding::HEXLOWER;
    use rand::{RngExt, SeedableRng};

    use super::*;

    #[test]
    fn test_endpoint_id_roundtrip() {
        let id = EndpointId::from_bytes(&[0xab; 32]);
        assert_eq!(EndpointId::from_str(&id.to_string()).unwrap(), id);
        assert_eq!(EndpointId::from_z32(&id.to_z32()).unwrap(), id);
        let bytes = postcard::to_stdvec(&id).unwrap();
        assert_eq!(bytes, [0xab; 32]);
        let decoded: EndpointId = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(decoded, id);
    }

    #[test]
    fn test_relay_id_postcard() {
        let public_key =
            RelayId::from_str("ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6")
                .unwrap();
        let bytes = postcard::to_stdvec(&public_key).unwrap();
        let expected = HEXLOWER
            .decode(b"ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6")
            .unwrap();
        assert_eq!(bytes, expected);
    }

    #[test]
    fn relay_id_json() {
        let key = RelayId::from_bytes(&[0; 32]).unwrap();
        let bytes = serde_json::to_string(&key).unwrap();
        let key2: RelayId = serde_json::from_str(&bytes).unwrap();
        assert_eq!(key, key2);
    }

    #[test]
    fn test_from_str() {
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(0u64);
        let key = RelaySecretKey::from_bytes(&rng.random());
        assert_eq!(
            RelaySecretKey::from_str(&HEXLOWER.encode(&key.to_bytes()))
                .unwrap()
                .to_bytes(),
            key.to_bytes()
        );

        assert_eq!(
            RelayId::from_str(&key.public().to_string()).unwrap(),
            key.public()
        );
    }

    #[test]
    fn test_regression_parse_endpoint_id_panic() {
        let not_a_endpoint_id = "foobarbaz";
        assert!(EndpointId::from_str(not_a_endpoint_id).is_err());
        assert!(RelayId::from_str(not_a_endpoint_id).is_err());
    }

    #[test]
    fn signature_postcard() {
        let key = RelaySecretKey::generate();
        let signature = key.sign(b"hello world");
        let bytes = postcard::to_stdvec(&signature).unwrap();
        let signature2: RelaySignature = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(signature, signature2);
    }
}
