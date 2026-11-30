use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use uuid::{Uuid, Variant};

use crate::drafts::{DraftId, Scope};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationKind {
    #[serde(rename = "Sales.Create")]
    SalesCreate,
    #[serde(rename = "Sales.Update")]
    SalesUpdate,
    #[serde(rename = "Sales.Post")]
    SalesPost,
    #[serde(rename = "Receipt.Create")]
    ReceiptCreate,
    #[serde(rename = "Receipt.Update")]
    ReceiptUpdate,
    #[serde(rename = "Receipt.Post")]
    ReceiptPost,
}

impl OperationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SalesCreate => "Sales.Create",
            Self::SalesUpdate => "Sales.Update",
            Self::SalesPost => "Sales.Post",
            Self::ReceiptCreate => "Receipt.Create",
            Self::ReceiptUpdate => "Receipt.Update",
            Self::ReceiptPost => "Receipt.Post",
        }
    }

    pub const fn method(self) -> &'static str {
        match self {
            Self::SalesUpdate | Self::ReceiptUpdate => "PUT",
            _ => "POST",
        }
    }

    pub const fn route_scope(self) -> &'static str {
        match self {
            Self::SalesCreate => "/api/v1/sales-receipts",
            Self::SalesUpdate => "/api/v1/sales-receipts/{saleId}/draft",
            Self::SalesPost => "/api/v1/sales-receipts/{saleId}/post",
            Self::ReceiptCreate => "/api/v1/goods-receipts",
            Self::ReceiptUpdate => "/api/v1/goods-receipts/{receiptId}/draft",
            Self::ReceiptPost => "/api/v1/goods-receipts/{receiptId}/post",
        }
    }

    pub const fn is_create(self) -> bool {
        matches!(self, Self::ReceiptCreate | Self::SalesCreate)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryProtocol {
    Web4,
    Web5,
    Readback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Catalog {
    Customers,
    Employees,
    Products,
    Warehouses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadbackKind {
    CatalogCreate(Catalog),
    CatalogUpdate(Catalog),
    CatalogSetActive(Catalog),
    SecurityMutation,
    SecurityImportApply,
}

impl ReadbackKind {
    pub const fn method(self) -> &'static str {
        match self {
            Self::CatalogUpdate(_) | Self::CatalogSetActive(_) => "PUT",
            _ => "POST",
        }
    }

    pub const fn catalog_resource(self) -> Option<&'static str> {
        use Catalog::{Customers, Employees, Products, Warehouses};

        match self {
            Self::CatalogCreate(catalog)
            | Self::CatalogUpdate(catalog)
            | Self::CatalogSetActive(catalog) => Some(match catalog {
                Customers => "/api/v1/catalog/customers",
                Employees => "/api/v1/catalog/employees",
                Products => "/api/v1/catalog/products",
                Warehouses => "/api/v1/catalog/warehouses",
            }),
            Self::SecurityMutation | Self::SecurityImportApply => None,
        }
    }

    pub const fn route_scope(self) -> &'static str {
        use Catalog::{Customers, Employees, Products, Warehouses};

        match self {
            Self::CatalogCreate(Customers) => "/api/v1/catalog/customers",
            Self::CatalogCreate(Employees) => "/api/v1/catalog/employees",
            Self::CatalogCreate(Products) => "/api/v1/catalog/products",
            Self::CatalogCreate(Warehouses) => "/api/v1/catalog/warehouses",
            Self::CatalogUpdate(Customers) => "/api/v1/catalog/customers/{id:int}",
            Self::CatalogUpdate(Employees) => "/api/v1/catalog/employees/{id:int}",
            Self::CatalogUpdate(Products) => "/api/v1/catalog/products/{id:int}",
            Self::CatalogUpdate(Warehouses) => "/api/v1/catalog/warehouses/{id:int}",
            Self::CatalogSetActive(Customers) => "/api/v1/catalog/customers/{id:int}/active",
            Self::CatalogSetActive(Employees) => "/api/v1/catalog/employees/{id:int}/active",
            Self::CatalogSetActive(Products) => "/api/v1/catalog/products/{id:int}/active",
            Self::CatalogSetActive(Warehouses) => "/api/v1/catalog/warehouses/{id:int}/active",
            Self::SecurityMutation => "/api/v1/security/mutations",
            Self::SecurityImportApply => "/api/v1/security/import/apply",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingKind {
    Journal(OperationKind),
    Readback(ReadbackKind),
}

impl PendingKind {
    fn permits_target(self, target: Option<i64>) -> bool {
        match self {
            Self::Journal(kind) if !kind.is_create() => target.is_some_and(|id| id > 0),
            Self::Readback(ReadbackKind::CatalogUpdate(_) | ReadbackKind::CatalogSetActive(_)) => {
                target.is_some_and(|id| id > 0 && i32::try_from(id).is_ok())
            }
            _ => target.is_none(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidRecord {
    OperationId,
    Protocol,
    Route,
    Target,
    Fingerprint,
    ReadbackCode,
    Draft,
}

impl std::fmt::Display for InvalidRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "invalid pending operation field: {self:?}")
    }
}

impl std::error::Error for InvalidRecord {}

/// Immutable recovery identity. The business request stays out of the durable record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingWrite {
    scope: Scope,
    operation_id: Uuid,
    protocol: RecoveryProtocol,
    kind: PendingKind,
    target_id: Option<i64>,
    fingerprint: String,
    draft_id: Option<DraftId>,
    readback_code: Option<String>,
}

pub struct StoredPending<'a> {
    pub scope: Scope,
    pub operation_id: &'a str,
    pub protocol: RecoveryProtocol,
    pub kind: PendingKind,
    pub method: &'a str,
    pub route_scope: &'a str,
    pub target_id: Option<i64>,
    pub fingerprint: String,
    pub draft_id: Option<DraftId>,
    pub readback_code: Option<String>,
}

impl PendingWrite {
    pub fn journaled(
        scope: Scope,
        protocol: RecoveryProtocol,
        kind: OperationKind,
        target_id: Option<i64>,
        fingerprint: String,
        draft_id: Option<DraftId>,
    ) -> Result<PreparedWrite, InvalidRecord> {
        let write = Self {
            scope,
            operation_id: Uuid::new_v4(),
            protocol,
            kind: PendingKind::Journal(kind),
            target_id,
            fingerprint,
            draft_id,
            readback_code: None,
        };
        write.validate()?;
        Ok(PreparedWrite(write))
    }

    pub fn readback(
        scope: Scope,
        kind: ReadbackKind,
        target_id: Option<i64>,
        fingerprint: String,
        create_code: Option<String>,
    ) -> Result<PreparedWrite, InvalidRecord> {
        let write = Self {
            scope,
            operation_id: Uuid::new_v4(),
            protocol: RecoveryProtocol::Readback,
            kind: PendingKind::Readback(kind),
            target_id,
            fingerprint,
            draft_id: None,
            readback_code: create_code,
        };
        write.validate()?;
        Ok(PreparedWrite(write))
    }

    pub fn restore(stored: StoredPending<'_>) -> Result<Self, InvalidRecord> {
        let operation_id = Uuid::parse_str(stored.operation_id)
            .ok()
            .filter(|id| is_v4(*id) && id.to_string() == stored.operation_id)
            .ok_or(InvalidRecord::OperationId)?;
        let write = Self {
            scope: stored.scope,
            operation_id,
            protocol: stored.protocol,
            kind: stored.kind,
            target_id: stored.target_id,
            fingerprint: stored.fingerprint,
            draft_id: stored.draft_id,
            readback_code: stored.readback_code,
        };
        write.validate()?;
        if write.method() != stored.method || write.route_scope() != stored.route_scope {
            return Err(InvalidRecord::Route);
        }
        Ok(write)
    }

    fn validate(&self) -> Result<(), InvalidRecord> {
        if matches!(self.protocol, RecoveryProtocol::Readback)
            != matches!(self.kind, PendingKind::Readback(_))
        {
            return Err(InvalidRecord::Protocol);
        }
        if !self.kind.permits_target(self.target_id) {
            return Err(InvalidRecord::Target);
        }
        if self.fingerprint.len() != 64
            || !self
                .fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(InvalidRecord::Fingerprint);
        }
        if self.draft_id.is_some_and(|id| id.as_uuid().is_nil())
            || (self.draft_id.is_some() && matches!(self.kind, PendingKind::Readback(_)))
        {
            return Err(InvalidRecord::Draft);
        }
        if let Some(code) = &self.readback_code
            && (!matches!(
                self.kind,
                PendingKind::Readback(ReadbackKind::CatalogCreate(_))
            ) || !code.chars().any(|character| {
                !matches!(
                    character,
                    ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{a0}'
                )
            }) || code.encode_utf16().count() > 128
                || code.contains('\0'))
        {
            return Err(InvalidRecord::ReadbackCode);
        }
        Ok(())
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    pub fn operation_id(&self) -> Uuid {
        self.operation_id
    }

    pub fn protocol(&self) -> RecoveryProtocol {
        self.protocol
    }

    pub fn kind(&self) -> PendingKind {
        self.kind
    }

    pub fn journal_kind(&self) -> Option<OperationKind> {
        match self.kind {
            PendingKind::Journal(kind) => Some(kind),
            PendingKind::Readback(_) => None,
        }
    }

    pub fn readback_kind(&self) -> Option<ReadbackKind> {
        match self.kind {
            PendingKind::Readback(kind) => Some(kind),
            PendingKind::Journal(_) => None,
        }
    }

    pub fn method(&self) -> &'static str {
        match self.kind {
            PendingKind::Journal(kind) => kind.method(),
            PendingKind::Readback(kind) => kind.method(),
        }
    }

    pub fn route_scope(&self) -> &'static str {
        match self.kind {
            PendingKind::Journal(kind) => kind.route_scope(),
            PendingKind::Readback(kind) => kind.route_scope(),
        }
    }

    pub fn target_id(&self) -> Option<i64> {
        self.target_id
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn draft_id(&self) -> Option<DraftId> {
        self.draft_id
    }

    pub fn readback_code(&self) -> Option<&str> {
        self.readback_code.as_deref()
    }

    pub fn matches_journal(&self, identity: JournalIdentity<'_>) -> bool {
        &self.scope == identity.scope
            && self.protocol == identity.protocol
            && self.operation_id == identity.operation_id
            && self.journal_kind() == Some(identity.kind)
            && self.method() == identity.method
            && self.route_scope() == identity.route_scope
            && self.target_id == identity.target_id
            && self.fingerprint == identity.fingerprint
    }

    /// Issue a release only for a matching original outcome validated by the adapter.
    pub fn committed(
        &self,
        identity: JournalIdentity<'_>,
        outcome_target: i64,
    ) -> Option<ReleasePermit> {
        (self.matches_journal(identity)
            && outcome_target > 0
            && self.target_id.is_none_or(|id| id == outcome_target))
        .then(|| ReleasePermit(self.clone()))
    }

    pub fn not_executed(
        &self,
        identity: JournalIdentity<'_>,
        certificate: &TerminalCertificate,
        baseline: &AuthorizedBaseline,
    ) -> Option<ReleasePermit> {
        (self.protocol == RecoveryProtocol::Web5
            && self.matches_journal(identity)
            && self == &baseline.pending
            && certificate == &baseline.certificate)
            .then(|| ReleasePermit(self.clone()))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct JournalIdentity<'a> {
    pub scope: &'a Scope,
    pub protocol: RecoveryProtocol,
    pub operation_id: Uuid,
    pub kind: OperationKind,
    pub method: &'a str,
    pub route_scope: &'a str,
    pub target_id: Option<i64>,
    pub fingerprint: &'a str,
}

#[derive(Debug)]
pub struct PreparedWrite(PendingWrite);

impl PreparedWrite {
    pub fn record(&self) -> &PendingWrite {
        &self.0
    }

    /// The storage adapter calls this after the reservation commits.
    pub fn admit(self) -> DispatchPermit {
        DispatchPermit {
            record: self.0,
            claimed: AtomicBool::new(false),
        }
    }
}

/// In-process attempt capability. Reopening storage never recreates this value.
#[derive(Debug)]
pub struct DispatchPermit {
    record: PendingWrite,
    claimed: AtomicBool,
}

impl DispatchPermit {
    pub fn record(&self) -> &PendingWrite {
        &self.record
    }

    /// Claim the one allowed dispatch after confirming this permit matches the request.
    pub fn claim_dispatch(&self) -> bool {
        !self.claimed.swap(true, Ordering::AcqRel)
    }

    /// Use only for a pre-dispatch outcome that proves the request was never sent.
    pub fn not_sent(self) -> ReleasePermit {
        ReleasePermit(self.record)
    }

    /// Use only after validating the exact direct response to this admitted attempt.
    pub fn acknowledged(self, scope: &Scope) -> Option<ReleasePermit> {
        (self.record.scope() == scope).then_some(ReleasePermit(self.record))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleasePermit(PendingWrite);

impl ReleasePermit {
    pub fn record(&self) -> &PendingWrite {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Fence {
    Clear,
    Owned(PendingWrite),
    OtherOwner,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalCertificate {
    decision_id: Uuid,
    case_id: String,
    decided_at_utc: String,
}

impl TerminalCertificate {
    pub fn new(decision_id: Uuid, case_id: String, decided_at_utc: String) -> Option<Self> {
        if !is_v4(decision_id)
            || !(1..=128).contains(&case_id.len())
            || !case_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            || !valid_terminal_instant(&decided_at_utc)
        {
            return None;
        }
        Some(Self {
            decision_id,
            case_id,
            decided_at_utc,
        })
    }

    pub fn decision_id(&self) -> Uuid {
        self.decision_id
    }

    pub fn case_id(&self) -> &str {
        &self.case_id
    }

    pub fn decided_at_utc(&self) -> &str {
        &self.decided_at_utc
    }
}

/// An authorized fresh baseline read associated with a specific terminal decision.
#[derive(Debug)]
pub struct AuthorizedBaseline {
    pending: PendingWrite,
    certificate: TerminalCertificate,
}

impl AuthorizedBaseline {
    /// Call after the authorized baseline read for the exact operation and scope.
    /// The evidence can settle the previous attempt without authorizing a new write.
    pub fn verified(
        pending: &PendingWrite,
        certificate: &TerminalCertificate,
        scope: &Scope,
        kind: OperationKind,
        target_id: Option<i64>,
    ) -> Option<Self> {
        (pending.protocol == RecoveryProtocol::Web5
            && pending.scope() == scope
            && pending.journal_kind() == Some(kind)
            && pending.target_id == target_id)
            .then(|| Self {
                pending: pending.clone(),
                certificate: certificate.clone(),
            })
    }
}

fn is_v4(id: Uuid) -> bool {
    id.get_version_num() == 4 && id.get_variant() == Variant::RFC4122
}

fn valid_terminal_instant(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 28
        || ![
            (4, b'-'),
            (7, b'-'),
            (10, b'T'),
            (13, b':'),
            (16, b':'),
            (19, b'.'),
            (27, b'Z'),
        ]
        .into_iter()
        .all(|(index, separator)| bytes[index] == separator)
    {
        return false;
    }
    let number = |start, end| {
        let digits: &[u8] = &bytes[start..end];
        digits.iter().all(u8::is_ascii_digit).then(|| {
            digits
                .iter()
                .fold(0_u16, |value, digit| value * 10 + u16::from(digit - b'0'))
        })
    };
    let (Some(year), Some(month), Some(day)) = (number(0, 4), number(5, 7), number(8, 10)) else {
        return false;
    };
    let last_day = match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return false,
    };
    year > 0
        && (1..=last_day).contains(&day)
        && number(11, 13).is_some_and(|hour| hour <= 23)
        && number(14, 16).is_some_and(|minute| minute <= 59)
        && number(17, 19).is_some_and(|second| second <= 59)
        && bytes[20..27].iter().all(u8::is_ascii_digit)
}
