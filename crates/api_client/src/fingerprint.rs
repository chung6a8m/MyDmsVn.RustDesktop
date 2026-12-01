//! The six WEB4 business mutations share a versioned canonical byte contract.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::dto::{
    DocumentId, ReceiptCreateRequest, ReceiptPostRequest, ReceiptUpdateRequest, SalesCreateRequest,
    SalesPostRequest, SalesUpdateRequest, decode_object,
};
use crate::scalar::canonical_version;

pub use client_core::recovery::OperationKind;

/// A canonicalized business intent. The validated epoch and operation ID are
/// part of operation identity outside the fingerprint payload.
#[derive(Debug, PartialEq, Eq)]
pub struct OperationIntent {
    canonical: String,
}

impl OperationIntent {
    pub fn parse(
        kind: OperationKind,
        target: Option<DocumentId>,
        request_body: &str,
    ) -> serde_json::Result<Self> {
        let create = matches!(
            kind,
            OperationKind::SalesCreate | OperationKind::ReceiptCreate
        );
        if create == target.is_some() {
            return Err(<serde_json::Error as serde::de::Error>::custom(
                "create requires a null target; update and post require a positive target",
            ));
        }

        // Validate raw JSON through the request types before constructing a
        // JSON DOM, so duplicate members cannot be collapsed before checking.
        match kind {
            OperationKind::SalesCreate => validate::<SalesCreateRequest>(request_body)?,
            OperationKind::SalesUpdate => validate::<SalesUpdateRequest>(request_body)?,
            OperationKind::SalesPost => validate::<SalesPostRequest>(request_body)?,
            OperationKind::ReceiptCreate => validate::<ReceiptCreateRequest>(request_body)?,
            OperationKind::ReceiptUpdate => validate::<ReceiptUpdateRequest>(request_body)?,
            OperationKind::ReceiptPost => validate::<ReceiptPostRequest>(request_body)?,
        }

        let mut body: Value = serde_json::from_str(request_body)?;
        if let Some(lines) = body.get_mut("lines") {
            let lines = lines.as_array_mut().expect("validated lines");
            for line in lines {
                for (key, value) in line.as_object_mut().expect("validated line") {
                    if matches!(key.as_str(), "qty" | "unitPrice" | "quantity" | "unitCost") {
                        *value = json!(fixed_four(value.as_str().expect("validated decimal")));
                    }
                }
            }
            body.as_object_mut()
                .expect("validated body")
                .entry("note")
                .or_insert(Value::Null);
        }
        if let Some(version) = body.get_mut("expectedVersion") {
            *version = json!(canonical_version(
                version.as_str().expect("validated version")
            ));
        }

        let mut intent = json!({
            "body": body,
            "contract": "web4-v1",
            "method": kind.method(),
            "operationKind": kind,
            "requestTargetId": target,
            "routeScope": kind.route_scope(),
        });
        // Member names are fixed ASCII wire keys. Sort independently of
        // serde_json's optional preserve_order feature; never reorder arrays.
        intent.sort_all_objects();
        Ok(Self {
            canonical: serde_json::to_string(&intent)?,
        })
    }

    pub fn canonical_json(&self) -> &str {
        &self.canonical
    }

    pub fn fingerprint(&self) -> String {
        format!("{:x}", Sha256::digest(self.canonical.as_bytes()))
    }
}

fn validate<T: serde::de::DeserializeOwned>(request_body: &str) -> serde_json::Result<()> {
    decode_object::<T>(request_body).map(|_| ())
}

fn fixed_four(text: &str) -> String {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    format!("{whole}.{fraction:0<4}")
}
