//! TLS 1.3 ML-DSA-65 raw-public-key certificate and signature verification.

use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, SignatureScheme,
    SupportedProtocolVersion,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature_with_raw_key},
    pki_types::CertificateDer as Certificate,
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use webpki_types::SubjectPublicKeyInfoDer;

/// The only TLS version we support is 1.3.
pub(super) const PROTOCOL_VERSIONS: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

const ML_DSA_65_ALG: MlDsa65AwsLc = MlDsa65AwsLc;
const SUPPORTED_SIG_ALGS: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[&ML_DSA_65_ALG],
    mapping: &[(SignatureScheme::ML_DSA_65, &[&ML_DSA_65_ALG])],
};

/// Raw FIPS 204 ML-DSA-65 public key length in bytes.
const ML_DSA_65_PUBLIC_KEY_LEN: usize = 1952;

/// Canonical DER SubjectPublicKeyInfo prefix for `id-ml-dsa-65`
/// (`2.16.840.1.101.3.4.3.18`, parameters absent) wrapping a 1952-byte BIT
/// STRING with zero unused bits:
///
/// ```text
/// 30 82 07 b2                                     SEQUENCE (1970 bytes)
///   30 0b                                         SEQUENCE (11 bytes)
///     06 09 60 86 48 01 65 03 04 03 12            OID 2.16.840.1.101.3.4.3.18
///   03 82 07 a1 00                                BIT STRING (1953 bytes, 0 unused)
/// ```
const ML_DSA_65_SPKI_PREFIX: &[u8; 22] = &[
    0x30, 0x82, 0x07, 0xb2, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03,
    0x12, 0x03, 0x82, 0x07, 0xa1, 0x00,
];

/// Canonical DER SubjectPublicKeyInfo length for ML-DSA-65.
pub const ML_DSA_65_SPKI_LEN: usize = ML_DSA_65_SPKI_PREFIX.len() + ML_DSA_65_PUBLIC_KEY_LEN;

/// Validates that `spki` is a canonical DER-encoded ML-DSA-65
/// SubjectPublicKeyInfo (RFC 9881 / FIPS 204) and returns the 1952-byte raw
/// public key slice.
pub fn validate_ml_dsa_65_spki(
    spki: &[u8],
) -> Result<&[u8; ML_DSA_65_PUBLIC_KEY_LEN], rustls::Error> {
    if spki.len() != ML_DSA_65_SPKI_LEN {
        return Err(rustls::Error::InvalidCertificate(
            CertificateError::BadEncoding,
        ));
    }
    let Some(raw_key) = spki.strip_prefix(ML_DSA_65_SPKI_PREFIX.as_slice()) else {
        return Err(rustls::Error::InvalidCertificate(
            CertificateError::BadEncoding,
        ));
    };
    raw_key
        .try_into()
        .map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadEncoding))
}

/// Server certificate verifier requiring an RFC 7250 ML-DSA-65 Raw Public Key
/// whose BLAKE3 digest matches the dialed [`iroh_base::EndpointId`].
#[derive(Default, Debug)]
pub(super) struct ServerCertificateVerifier;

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
        let Some(expected_id) = super::name::decode(dns_name.as_ref()) else {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName,
            ));
        };
        if !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ));
        }
        validate_ml_dsa_65_spki(end_entity.as_ref())?;
        if super::pq::endpoint_id_from_spki(end_entity.as_ref()) != expected_id {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ));
        }
        Ok(ServerCertVerified::assertion())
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
        validate_ml_dsa_65_spki(cert.as_ref())?;
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            &SUPPORTED_SIG_ALGS,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        SUPPORTED_SIG_ALGS.supported_schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// Client certificate verifier requiring an RFC 7250 ML-DSA-65 Raw Public Key.
#[derive(Default, Debug)]
pub(super) struct ClientCertificateVerifier;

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
        if !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ));
        }
        validate_ml_dsa_65_spki(end_entity.as_ref())?;
        Ok(ClientCertVerified::assertion())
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
        validate_ml_dsa_65_spki(cert.as_ref())?;
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            &SUPPORTED_SIG_ALGS,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        SUPPORTED_SIG_ALGS.supported_schemes()
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[][..]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[derive(Debug)]
struct MlDsa65AwsLc;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::{name, pq::SecretKey};

    #[test]
    fn canonical_ml_dsa_65_spki_prefix_matches_rustls() {
        let synthetic =
            rustls::sign::public_key_to_spki(&webpki_types::alg_id::ML_DSA_65, [0x42u8; 1952]);
        assert_eq!(synthetic.as_ref().len(), ML_DSA_65_SPKI_LEN);
        assert_eq!(
            &synthetic.as_ref()[..ML_DSA_65_SPKI_PREFIX.len()],
            ML_DSA_65_SPKI_PREFIX
        );
        let raw = validate_ml_dsa_65_spki(synthetic.as_ref()).unwrap();
        assert_eq!(raw, &[0x42u8; 1952]);
    }

    #[test]
    fn verifiers_accept_valid_ml_dsa_65_spki_and_reject_malformed_eagerly() {
        let key = SecretKey::from_bytes(&[11; 32]);
        let valid_cert = Certificate::from(key.spki().to_vec());
        let server_name =
            rustls::pki_types::ServerName::try_from(name::encode(key.public())).unwrap();
        let now = rustls::pki_types::UnixTime::now();

        ClientCertificateVerifier
            .verify_client_cert(&valid_cert, &[], now)
            .expect("valid client ML-DSA-65 SPKI");
        ServerCertificateVerifier
            .verify_server_cert(&valid_cert, &[], &server_name, &[], now)
            .expect("valid server ML-DSA-65 SPKI");

        // Intermediates are rejected on both sides.
        assert!(
            ClientCertificateVerifier
                .verify_client_cert(&valid_cert, std::slice::from_ref(&valid_cert), now)
                .is_err()
        );
        assert!(
            ServerCertificateVerifier
                .verify_server_cert(
                    &valid_cert,
                    std::slice::from_ref(&valid_cert),
                    &server_name,
                    &[],
                    now,
                )
                .is_err()
        );

        let mut truncated = key.spki().to_vec();
        truncated.pop();

        let mut trailing_garbage = key.spki().to_vec();
        trailing_garbage.push(0x00);

        let mut bad_unused_bits = key.spki().to_vec();
        bad_unused_bits[ML_DSA_65_SPKI_PREFIX.len() - 1] = 0x01;

        let mut wrong_oid = key.spki().to_vec();
        // Flip the final ML-DSA-65 OID byte (0x12 -> 0x13, ML-DSA-87).
        wrong_oid[16] = 0x13;

        let ed25519_spki =
            rustls::sign::public_key_to_spki(&webpki_types::alg_id::ED25519, [0x55u8; 32])
                .as_ref()
                .to_vec();

        for bad in [
            vec![],
            truncated,
            trailing_garbage,
            bad_unused_bits,
            wrong_oid,
            ed25519_spki,
        ] {
            let bad_cert = Certificate::from(bad.clone());
            assert!(
                ClientCertificateVerifier
                    .verify_client_cert(&bad_cert, &[], now)
                    .is_err(),
                "client verifier must reject malformed/non-ML-DSA-65 SPKI (len {})",
                bad.len()
            );
            // Even if the expected EndpointId were derived from the malformed bytes,
            // ServerCertificateVerifier must reject the non-canonical/non-ML-DSA-65 SPKI.
            let matching_id = crate::tls::pq::endpoint_id_from_spki(&bad);
            let matching_name =
                rustls::pki_types::ServerName::try_from(name::encode(matching_id)).unwrap();
            assert!(
                ServerCertificateVerifier
                    .verify_server_cert(&bad_cert, &[], &matching_name, &[], now)
                    .is_err(),
                "server verifier must reject malformed/non-ML-DSA-65 SPKI (len {})",
                bad.len()
            );
        }
    }
}
