//! Support for handling DNS resource records for dialing by [`EndpointId`].
//!
//! DNS records are published under the following names:
//!
//! `_iroh.<z32-endpoint-id>.<origin-domain> TXT`
//!
//! The returned TXT records must contain a string value of the form `key=value` as defined
//! in [RFC1464].
//!
//! [RFC1464]: https://www.rfc-editor.org/rfc/rfc1464

use std::{collections::BTreeMap, fmt::Display, hash::Hash, str::FromStr};

use iroh_base::{RelayId, RelaySecretKey};
use n0_error::{e, stack_error};

use crate::pkarr;

/// The DNS name for the iroh TXT record.
pub const IROH_TXT_NAME: &str = "_iroh";

#[allow(missing_docs)]
#[stack_error(derive, add_meta)]
#[non_exhaustive]
pub enum EncodingError {
    #[error(transparent)]
    FailedBuildingPacket {
        #[error(std_err)]
        source: pkarr::SignedPacketBuildError,
    },
}

#[allow(missing_docs)]
#[stack_error(derive, add_meta, from_sources)]
#[non_exhaustive]
pub enum ParseError {
    #[error("Expected format `key=value`, received `{s}`")]
    UnexpectedFormat { s: String },
    #[error("Could not convert key to Attr")]
    AttrFromString { key: String },
    #[error("Expected 2 labels, received {num_labels}")]
    NumLabels { num_labels: usize },
    #[error("Could not parse labels")]
    Utf8 {
        #[error(std_err)]
        source: std::str::Utf8Error,
    },
    #[error("Record is not an `iroh` record, expected `_iroh`, got `{label}`")]
    NotAnIrohRecord { label: String },
    #[error(transparent)]
    DecodingError { source: iroh_base::KeyParsingError },
}

/// Parses a [`RelayId`] from an iroh DNS name.
///
/// Takes a DNS name and expects the first label to be [`IROH_TXT_NAME`] and the second
/// label to be a z32 encoded [`RelayId`]. Ignores subsequent labels.
fn relay_id_from_txt_name(name: &str) -> Result<RelayId, ParseError> {
    let num_labels = name.split(".").count();
    if num_labels < 2 {
        return Err(e!(ParseError::NumLabels { num_labels }));
    }
    let mut labels = name.split(".");
    let label = labels.next().expect("checked above");
    if label != IROH_TXT_NAME {
        return Err(e!(ParseError::NotAnIrohRecord {
            label: label.to_string()
        }));
    }
    let label = labels.next().expect("checked above");
    let relay_id = RelayId::from_z32(label)?;
    Ok(relay_id)
}

/// The attributes supported by iroh for [`IROH_TXT_NAME`] DNS resource records.
///
/// The resource record uses the lower-case names.
#[derive(
    Debug, strum::Display, strum::AsRefStr, strum::EnumString, Hash, Eq, PartialEq, Ord, PartialOrd,
)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum IrohAttr {
    /// URL of home relay.
    Relay,
    /// Address (IP or custom transport).
    Addr,
    /// User-defined data
    UserData,
}

/// Attributes parsed from [`IROH_TXT_NAME`] TXT records.
///
/// This struct is generic over the key type. When using with [`String`], this will parse
/// all attributes. Can also be used with an enum, if it implements [`FromStr`] and
/// [`Display`].
#[derive(Debug)]
pub(crate) struct TxtAttrs<T> {
    relay_id: RelayId,
    attrs: BTreeMap<T, Vec<String>>,
}

impl<T: FromStr + Display + Hash + Ord> TxtAttrs<T> {
    /// Creates [`TxtAttrs`] from a relay id and an iterator of key-value pairs.
    pub(crate) fn from_parts(
        relay_id: RelayId,
        pairs: impl Iterator<Item = (T, String)>,
    ) -> Self {
        let mut attrs: BTreeMap<T, Vec<String>> = BTreeMap::new();
        for (k, v) in pairs {
            attrs.entry(k).or_default().push(v);
        }
        Self { attrs, relay_id }
    }

    /// Creates [`TxtAttrs`] from a relay id and an iterator of "{key}={value}" strings.
    fn from_strings(
        relay_id: RelayId,
        strings: impl Iterator<Item = String>,
    ) -> Result<Self, ParseError> {
        let mut attrs: BTreeMap<T, Vec<String>> = BTreeMap::new();
        for s in strings {
            let mut parts = s.split('=');
            let (Some(key), Some(value)) = (parts.next(), parts.next()) else {
                return Err(e!(ParseError::UnexpectedFormat { s }));
            };
            let attr = T::from_str(key).map_err(|_| {
                e!(ParseError::AttrFromString {
                    key: key.to_string()
                })
            })?;
            attrs.entry(attr).or_default().push(value.to_string());
        }
        Ok(Self { attrs, relay_id })
    }

    /// Returns the parsed attributes.
    pub(crate) fn attrs(&self) -> &BTreeMap<T, Vec<String>> {
        &self.attrs
    }

    /// Returns the relay routing id.
    pub(crate) fn relay_id(&self) -> RelayId {
        self.relay_id
    }

    /// Parses TXT record lookup results.
    ///
    /// The `name` is the queried DNS name. The `lookup` iterator yields TXT record
    /// values that implement [`Display`].
    pub(crate) fn from_txt_lookup(
        name: String,
        lookup: impl Iterator<Item = impl Display>,
    ) -> Result<Self, ParseError> {
        let queried_relay_id = relay_id_from_txt_name(&name)?;
        let strings = lookup.map(|record| record.to_string());
        Self::from_strings(queried_relay_id, strings)
    }

    /// Parses a [`pkarr::SignedPacket`].
    pub(crate) fn from_pkarr_signed_packet(
        packet: &pkarr::SignedPacket,
    ) -> Result<Self, ParseError> {
        let relay_id = packet.public_key();
        let txt_strs = packet.txt_records(IROH_TXT_NAME);
        Self::from_strings(relay_id, txt_strs.into_iter())
    }

    /// Converts to `{key}={value}` strings.
    pub(crate) fn to_txt_strings(&self) -> impl Iterator<Item = String> + '_ {
        self.attrs
            .iter()
            .flat_map(move |(k, vs)| vs.iter().map(move |v| format!("{k}={v}")))
    }

    /// Creates a [`pkarr::SignedPacket`]
    ///
    /// This constructs a DNS packet and signs it with a [`RelaySecretKey`].
    pub(crate) fn to_pkarr_signed_packet(
        &self,
        secret_key: &RelaySecretKey,
        ttl: u32,
    ) -> Result<pkarr::SignedPacket, EncodingError> {
        let signed_packet = pkarr::SignedPacket::from_txt_strings(
            secret_key,
            IROH_TXT_NAME,
            self.to_txt_strings(),
            ttl,
        )
        .map_err(|err| e!(EncodingError::FailedBuildingPacket, err))?;
        Ok(signed_packet)
    }
}
