//! Reserve and send one nonjournalled Catalog or Security mutation. Readback
//! remains observational and cannot release an ambiguous write.

use std::{collections::BTreeMap, fmt};

use client_core::{
    drafts::Scope,
    recovery::{DispatchPermit, PendingWrite, PreparedWrite, ReadbackKind},
};
use serde::{Deserialize, Deserializer, de};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use crate::{
    auth::SessionClient,
    dto::decode_object,
    transport::{MAX_REQUEST_BODY, RequestFailure},
};

pub use crate::web4::FreezeError;

pub struct FrozenReadback {
    record: PendingWrite,
    body: Vec<u8>,
}

impl FrozenReadback {
    pub fn new(
        scope: Scope,
        kind: ReadbackKind,
        target_id: Option<i64>,
        original_body: &str,
    ) -> Result<(Self, PreparedWrite), FreezeError> {
        let (fingerprint, create_code) = identity(kind, original_body)?;
        let prepared = PendingWrite::readback(scope, kind, target_id, fingerprint, create_code)
            .map_err(|_| FreezeError::InvalidRecord)?;
        let frozen = Self {
            record: prepared.record().clone(),
            body: original_body.as_bytes().to_vec(),
        };
        Ok((frozen, prepared))
    }

    pub fn record(&self) -> &PendingWrite {
        &self.record
    }

    /// The feature adapter supplies the endpoint's exact success decoder. A
    /// decoder failure after transmission remains an ambiguous write.
    pub async fn dispatch<T>(
        self,
        permit: &DispatchPermit,
        client: &SessionClient,
        generation: u64,
        decode: impl FnOnce(&str) -> serde_json::Result<T>,
    ) -> Result<T, RequestFailure> {
        client
            .send_fenced(generation, permit, &self.record, self.body, decode)
            .await
    }
}

pub(crate) fn identity(
    kind: ReadbackKind,
    body: &str,
) -> Result<(String, Option<String>), FreezeError> {
    if body.len() > MAX_REQUEST_BODY {
        return Err(FreezeError::InvalidRequest);
    }
    let fields: Fields = decode_object(body).map_err(|_| FreezeError::InvalidRequest)?;
    let create_code = if matches!(kind, ReadbackKind::CatalogCreate(_)) {
        let raw = fields.0.get("code").ok_or(FreezeError::InvalidRequest)?;
        let code: String =
            serde_json::from_str(raw.get()).map_err(|_| FreezeError::InvalidRequest)?;
        Some(code.trim().to_owned())
    } else {
        None
    };
    Ok((
        format!("{:x}", Sha256::digest(body.as_bytes())),
        create_code,
    ))
}

struct Fields(BTreeMap<String, Box<RawValue>>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ReadFields;

        impl<'de> de::Visitor<'de> for ReadFields {
            type Value = Fields;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object with unique names")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut access: A) -> Result<Fields, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((name, value)) = access.next_entry::<String, Box<RawValue>>()? {
                    if fields.insert(name, value).is_some() {
                        return Err(de::Error::custom("duplicate readback write field"));
                    }
                }
                Ok(Fields(fields))
            }
        }

        deserializer.deserialize_map(ReadFields)
    }
}
