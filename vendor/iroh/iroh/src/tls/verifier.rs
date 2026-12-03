//! TLS 1.3 certificates and handshakes handling.
//!
//! This module handles a verification of a client/server certificate chain
//! and signatures allegedly by the given certificates, or using raw public keys.

use iroh_base::{PublicKey, Signature};
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, SignatureScheme,
    SupportedProtocolVersion,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature_with_raw_key},
    pki_types::CertificateDer as Certificate,
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use webpki_types::SubjectPublicKeyInfoDer;

/// The only TLS version we support is 1.3
pub(super) const PROTOCOL_VERSIONS: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

const ED25519_DALEK: Ed25519Dalek = Ed25519Dalek;
const SUPPORTED_SIG_ALGS: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[&ED25519_DALEK],
    mapping: &[(SignatureScheme::ED25519, &[&ED25519_DALEK])],
};

#[cfg(feature = "tls-aws-lc-rs")]
const ML_DSA_65_ALG: MlDsa65AwsLc = MlDsa65AwsLc;
#[cfg(feature = "tls-aws-lc-rs")]
const SUPPORTED_PQ_SIG_ALGS: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[&ML_DSA_65_ALG],
    mapping: &[(SignatureScheme::ML_DSA_65, &[&ML_DSA_65_ALG])],
};

/// Implementation of the `rustls` certificate verification traits
///
/// Only TLS 1.3 is supported. TLS 1.2 should be disabled in the configuration of `rustls`.
#[derive(Default, Debug)]
pub(super) enum ServerCertificateVerifier {
    #[default]
    Ed25519,
    #[cfg(feature = "tls-aws-lc-rs")]
    MlDsa65,
}

impl ServerCertVerifier for ServerCertificateVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &Certificate,
        intermediates: &[Certificate],
        server_name: &rustls::pki_types::ServerName,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let rustls::pki_types::ServerName::DnsName(dns_name) = server_name else {
            return Err(rustls::Error::UnsupportedNameType);
        };

        match self {
            Self::Ed25519 => {
                let Some(remote_peer_id) = super::name::decode(dns_name.as_ref()) else {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::NotValidForName,
                    ));
                };

                if !intermediates.is_empty() {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::UnknownIssuer,
                    ));
                }

                let end_entity_as_spki = SubjectPublicKeyInfoDer::from(end_entity.as_ref());
                let remote_public_spki = rustls::sign::public_key_to_spki(
                    &webpki_types::alg_id::ED25519,
                    remote_peer_id.as_bytes(),
                );

                // This effectively checks that the `end_entity_as_spki` bytes have the expected
                // (constant) 12 byte prefix (consisting of the Ed25519 public key ASN.1 object
                // identifier, some ASN.1 DER encoding bytes signaling that this is a SPKI and
                // consists of the object identifier and a bit sequence, a zero byte indicating
                // that the bit sequence is padded with 0 additional bits) matches, as well as
                // the public key bytes match the `remote_peer_id` public key bytes.
                if remote_public_spki != end_entity_as_spki {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::UnknownIssuer,
                    ));
                }

                Ok(ServerCertVerified::assertion())
            }
            #[cfg(feature = "tls-aws-lc-rs")]
            Self::MlDsa65 => {
                let Some(expected_bytes) = super::name::decode_bytes(dns_name.as_ref()) else {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::NotValidForName,
                    ));
                };
                let expected_id = super::pq::PqIdentityId::from_bytes(expected_bytes);

                // Expect `[ml_dsa_65_spki, routing_endpoint_id_32b]`.
                let [routing] = intermediates else {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::UnknownIssuer,
                    ));
                };
                let Ok(routing_bytes): Result<[u8; 32], _> = routing.as_ref().try_into() else {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::BadEncoding,
                    ));
                };
                if PublicKey::from_bytes(&routing_bytes).is_err() {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::BadEncoding,
                    ));
                }

                if super::pq::PqIdentityId::from_spki(end_entity.as_ref()) != expected_id {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::UnknownIssuer,
                    ));
                }

                Ok(ServerCertVerified::assertion())
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &Certificate,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &Certificate,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algs = match self {
            Self::Ed25519 => &SUPPORTED_SIG_ALGS,
            #[cfg(feature = "tls-aws-lc-rs")]
            Self::MlDsa65 => &SUPPORTED_PQ_SIG_ALGS,
        };
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            algs,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        match self {
            Self::Ed25519 => SUPPORTED_SIG_ALGS.supported_schemes(),
            #[cfg(feature = "tls-aws-lc-rs")]
            Self::MlDsa65 => SUPPORTED_PQ_SIG_ALGS.supported_schemes(),
        }
    }

    fn requires_raw_public_keys(&self) -> bool {
        matches!(self, Self::Ed25519)
    }
}

/// Implementation of the `rustls` certificate verification traits.
///
/// Only TLS 1.3 is supported. TLS 1.2 should be disabled in the configuration of `rustls`.
#[derive(Default, Debug)]
pub(super) enum ClientCertificateVerifier {
    #[default]
    Ed25519,
    #[cfg(feature = "tls-aws-lc-rs")]
    MlDsa65,
}

/// We require one of the following client certificate configurations:
///
/// - a valid raw public key configuration (Ed25519 mode), or
/// - `[ml_dsa_65_spki, routing_endpoint_id_32b]` (ML-DSA-65 mode)
impl ClientCertVerifier for ClientCertificateVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn verify_client_cert(
        &self,
        end_entity: &Certificate,
        intermediates: &[Certificate],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        match self {
            Self::Ed25519 => {
                if !intermediates.is_empty() {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::UnknownIssuer,
                    ));
                }

                // Beyond checking for no intermediates, we don't check the client certificate.
                // The actual signatures are already verified - this ensures authentication.
                Ok(ClientCertVerified::assertion())
            }
            #[cfg(feature = "tls-aws-lc-rs")]
            Self::MlDsa65 => {
                let [routing] = intermediates else {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::UnknownIssuer,
                    ));
                };
                let Ok(routing_bytes): Result<[u8; 32], _> = routing.as_ref().try_into() else {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::BadEncoding,
                    ));
                };
                if PublicKey::from_bytes(&routing_bytes).is_err() || end_entity.is_empty() {
                    return Err(rustls::Error::InvalidCertificate(
                        CertificateError::BadEncoding,
                    ));
                }
                Ok(ClientCertVerified::assertion())
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &Certificate,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &Certificate,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algs = match self {
            Self::Ed25519 => &SUPPORTED_SIG_ALGS,
            #[cfg(feature = "tls-aws-lc-rs")]
            Self::MlDsa65 => &SUPPORTED_PQ_SIG_ALGS,
        };
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            algs,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        match self {
            Self::Ed25519 => SUPPORTED_SIG_ALGS.supported_schemes(),
            #[cfg(feature = "tls-aws-lc-rs")]
            Self::MlDsa65 => SUPPORTED_PQ_SIG_ALGS.supported_schemes(),
        }
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[][..]
    }

    fn requires_raw_public_keys(&self) -> bool {
        matches!(self, Self::Ed25519)
    }
}

#[cfg(feature = "tls-aws-lc-rs")]
#[derive(Debug)]
struct MlDsa65AwsLc;

#[cfg(feature = "tls-aws-lc-rs")]
impl webpki_types::SignatureVerificationAlgorithm for MlDsa65AwsLc {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), webpki_types::InvalidSignature> {
        aws_lc_rs::signature::UnparsedPublicKey::new(&aws_lc_rs::signature::ML_DSA_65, public_key)
            .verify(message, signature)
            .map_err(|_| webpki_types::InvalidSignature)
    }

    fn public_key_alg_id(&self) -> webpki_types::AlgorithmIdentifier {
        webpki_types::alg_id::ML_DSA_65
    }

    fn signature_alg_id(&self) -> webpki_types::AlgorithmIdentifier {
        webpki_types::alg_id::ML_DSA_65
    }

    fn fips(&self) -> bool {
        true
    }
}

#[derive(Debug)]
struct Ed25519Dalek;

impl webpki_types::SignatureVerificationAlgorithm for Ed25519Dalek {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), webpki_types::InvalidSignature> {
        let public_key =
            PublicKey::try_from(public_key).map_err(|_| webpki_types::InvalidSignature)?;
        let signature =
            Signature::try_from(signature).map_err(|_| webpki_types::InvalidSignature)?;
        public_key
            .verify(message, &signature)
            .map_err(|_| webpki_types::InvalidSignature)
    }

    fn public_key_alg_id(&self) -> webpki_types::AlgorithmIdentifier {
        webpki_types::alg_id::ED25519
    }

    fn signature_alg_id(&self) -> webpki_types::AlgorithmIdentifier {
        webpki_types::alg_id::ED25519
    }

    fn fips(&self) -> bool {
        false
    }
}
