//! Implementation of encoding iroh [`EndpointId`]s as synthetic DNS names for
//! local `ServerCertificateVerifier` verification.

use data_encoding::BASE32_DNSSEC;
use iroh_base::EndpointId;

pub(crate) fn encode(endpoint_id: EndpointId) -> String {
    format!(
        "{}.iroh.invalid",
        BASE32_DNSSEC.encode(endpoint_id.as_bytes())
    )
}

pub(crate) fn decode(name: &str) -> Option<EndpointId> {
    let [base32_endpoint_id, "iroh", "invalid"] = name.split('.').collect::<Vec<_>>()[..] else {
        return None;
    };
    let bytes: [u8; 32] = BASE32_DNSSEC
        .decode(base32_endpoint_id.as_bytes())
        .ok()?
        .try_into()
        .ok()?;
    Some(EndpointId::from_bytes(&bytes))
}

#[cfg(test)]
mod tests {
    use rand::{RngExt, SeedableRng};

    use crate::SecretKey;

    #[test]
    fn test_roundtrip() {
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(0u64);
        let key = SecretKey::from_bytes(&rng.random());
        let endpoint_id = key.public();
        assert_eq!(
            Some(endpoint_id),
            super::decode(&super::encode(endpoint_id))
        );
    }
}
