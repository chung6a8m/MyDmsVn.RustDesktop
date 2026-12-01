use std::{collections::HashSet, num::NonZeroI32};

use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::{receipt::ReceiptDraft, sales::SalesDraft};

/// Identity from an authenticated API origin and verified deployment context.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Scope {
    origin: String,
    deployment_epoch: Uuid,
    actor: NonZeroI32,
}

impl Scope {
    /// Construct only after the caller has verified the server context and actor.
    pub fn from_verified_context(origin: &str, epoch: &str, actor: i32) -> Option<Self> {
        let url = Url::parse(origin).ok()?;
        let canonical = url.origin().ascii_serialization();
        if url.scheme() != "https" || canonical != origin {
            return None;
        }
        let deployment_epoch = Uuid::parse_str(epoch).ok()?;
        if deployment_epoch.is_nil() || deployment_epoch.to_string() != epoch {
            return None;
        }
        Some(Self {
            origin: canonical,
            deployment_epoch,
            actor: NonZeroI32::new(actor).filter(|actor| actor.get() > 0)?,
        })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn deployment_epoch(&self) -> Uuid {
        self.deployment_epoch
    }

    pub fn actor(&self) -> i32 {
        self.actor.get()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct DraftId(Uuid);

impl DraftId {
    pub fn parse(value: &str) -> Option<Self> {
        let uuid = Uuid::parse_str(value).ok()?;
        (!uuid.is_nil() && uuid.to_string() == value).then_some(Self(uuid))
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct LineId(pub u64);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "data")]
pub enum DraftBody {
    ReceiptSample(Vec<DraftLine>),
    Receipt(Box<ReceiptDraft>),
    Sales(Box<SalesDraft>),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DraftLine {
    pub id: LineId,
    pub cells: [String; 2],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Draft {
    pub id: DraftId,
    pub body: DraftBody,
}

impl Draft {
    pub fn sales() -> Self {
        Self {
            id: DraftId(Uuid::new_v4()),
            body: DraftBody::Sales(Box::default()),
        }
    }

    pub fn receipt() -> Self {
        Self {
            id: DraftId(Uuid::new_v4()),
            body: DraftBody::Receipt(Box::default()),
        }
    }

    pub fn receipt_sample() -> Self {
        Self {
            id: DraftId(Uuid::new_v4()),
            body: DraftBody::ReceiptSample(
                (1..=32)
                    .map(|id| DraftLine {
                        id: LineId(id),
                        cells: Default::default(),
                    })
                    .collect(),
            ),
        }
    }

    pub fn is_valid(&self) -> bool {
        !self.id.0.is_nil()
            && match &self.body {
                DraftBody::ReceiptSample(lines) => {
                    let ids: HashSet<_> = lines.iter().map(|line| line.id).collect();
                    !lines.is_empty() && ids.len() == lines.len() && !ids.contains(&LineId(0))
                }
                DraftBody::Receipt(receipt) => receipt.is_valid_for_storage(),
                DraftBody::Sales(sales) => sales.is_valid_for_storage(),
            }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredDraft {
    pub draft: Draft,
    pub revision: u64,
}
