//! Original keyed writes and protected status for the six journalled commands.

use std::{collections::HashSet, fmt};

use client_core::{
    drafts::{DraftId, Scope},
    recovery::{
        AuthorizedBaseline, DispatchPermit, JournalIdentity, OperationKind, PendingWrite,
        PreparedWrite, RecoveryProtocol, ReleasePermit, TerminalCertificate,
    },
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, value::RawValue};
use uuid::Uuid;

use crate::{
    auth::{ClientError, OperationProfile, ProtectedRequest, SessionClient},
    dto::{
        DocumentId, DocumentStatus, InputDecimal, PositiveInt32, ReceiptDetail, ReceiptPost,
        SalesDetail, SalesPost, decode_success,
    },
    fingerprint::OperationIntent,
    transport::{Delivery, HeaderMap, MAX_REQUEST_BODY, RequestFailure},
};

const IDEMPOTENCY_KEY: &str = "idempotency-key";
const EPOCH: &str = "x-mydmsvn-deployment-epoch";
const FINGERPRINT: &str = "x-mydmsvn-operation-fingerprint";
const MAX_RESULT: usize = 1_048_576;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FreezeError {
    InvalidRequest,
    InvalidRecord,
}

impl fmt::Display for FreezeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest => {
                formatter.write_str("Invalid journalled mutation body or target")
            }
            Self::InvalidRecord => formatter.write_str("Invalid pending write identity"),
        }
    }
}

impl std::error::Error for FreezeError {}

/// An exact request bound to a newly allocated pending record. Consumed on
/// dispatch so the same prepared body cannot be emitted more than once.
pub struct FrozenMutation {
    record: PendingWrite,
    route: String,
    body: Vec<u8>,
}

impl FrozenMutation {
    pub fn new(
        scope: Scope,
        protocol: RecoveryProtocol,
        kind: OperationKind,
        target_id: Option<i64>,
        draft_id: Option<DraftId>,
        original_body: &str,
    ) -> Result<(Self, PreparedWrite), FreezeError> {
        let digest = fingerprint(kind, target_id, original_body)?;
        let prepared = PendingWrite::journaled(scope, protocol, kind, target_id, digest, draft_id)
            .map_err(|_| FreezeError::InvalidRecord)?;
        let mutation = Self {
            record: prepared.record().clone(),
            route: crate::auth::write_route(prepared.record()),
            body: original_body.as_bytes().to_vec(),
        };
        Ok((mutation, prepared))
    }

    pub fn record(&self) -> &PendingWrite {
        &self.record
    }

    pub fn route(&self) -> &str {
        &self.route
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub async fn dispatch(
        self,
        permit: &DispatchPermit,
        client: &SessionClient,
        generation: u64,
    ) -> Result<CommittedOutcome, RequestFailure> {
        client
            .send_fenced(generation, permit, &self.record, self.body, |raw| {
                decode_acknowledgement(&self.record, raw)
            })
            .await
    }
}

pub(crate) fn fingerprint(
    kind: OperationKind,
    target_id: Option<i64>,
    body: &str,
) -> Result<String, FreezeError> {
    if body.len() > MAX_REQUEST_BODY {
        return Err(FreezeError::InvalidRequest);
    }
    let target = target_id
        .map(|id| DocumentId::try_from(id.to_string()))
        .transpose()
        .map_err(|_| FreezeError::InvalidRequest)?;
    OperationIntent::parse(kind, target, body)
        .map(|intent| intent.fingerprint())
        .map_err(|_| FreezeError::InvalidRequest)
}

pub(crate) fn write_headers(record: &PendingWrite) -> HeaderMap {
    HeaderMap::from_iter([
        (
            IDEMPOTENCY_KEY.parse().expect("header name"),
            uuid_header(record.operation_id()),
        ),
        (
            EPOCH.parse().expect("header name"),
            uuid_header(record.scope().deployment_epoch()),
        ),
    ])
}

/// Keep the four distinct original v1 outcomes. In particular Receipt Post
/// does not contain a rowversion and Sales Post does.
#[derive(Debug)]
pub enum OriginalOutcome {
    ReceiptDraft(ReceiptDetail),
    SalesDraft(SalesDetail),
    ReceiptPosted(ReceiptPost),
    SalesPosted(SalesPost),
}

#[derive(Debug)]
pub struct CommittedOutcome {
    record: PendingWrite,
    document_id: i64,
    data: OriginalOutcome,
}

impl CommittedOutcome {
    pub fn record(&self) -> &PendingWrite {
        &self.record
    }

    pub fn document_id(&self) -> i64 {
        self.document_id
    }

    pub fn data(&self) -> &OriginalOutcome {
        &self.data
    }

    pub(crate) fn into_data(self) -> OriginalOutcome {
        self.data
    }
}

fn decode_acknowledgement(
    record: &PendingWrite,
    raw: &str,
) -> serde_json::Result<CommittedOutcome> {
    require((1..=MAX_RESULT).contains(&raw.len()))?;
    let (document_id, data) = match record.journal_kind().ok_or_else(invalid)? {
        OperationKind::ReceiptCreate | OperationKind::ReceiptUpdate => {
            let draft: ReceiptDetail = decode_success(raw)?;
            validate_receipt_draft(&draft)?;
            (draft.receipt_id.get(), OriginalOutcome::ReceiptDraft(draft))
        }
        OperationKind::SalesCreate | OperationKind::SalesUpdate => {
            let draft: SalesDetail = decode_success(raw)?;
            validate_sales_draft(&draft, raw)?;
            (draft.sale_id.get(), OriginalOutcome::SalesDraft(draft))
        }
        OperationKind::ReceiptPost => {
            let result: ReceiptPost = decode_success(raw)?;
            (
                result.receipt_id.get(),
                OriginalOutcome::ReceiptPosted(result),
            )
        }
        OperationKind::SalesPost => {
            let result: SalesPost = decode_success(raw)?;
            (result.sale_id.get(), OriginalOutcome::SalesPosted(result))
        }
    };
    require(
        record
            .target_id()
            .is_none_or(|target| target == document_id),
    )?;
    Ok(CommittedOutcome {
        record: record.clone(),
        document_id,
        data,
    })
}

fn validate_receipt_draft(draft: &ReceiptDetail) -> serde_json::Result<()> {
    require(
        draft.status == DocumentStatus::Draft
            && draft.posted_at_utc.is_none()
            && draft.warehouse_display_name.is_none()
            && draft.employee_display_name.is_none()
            && draft.warehouse_is_active
            && draft.employee_is_active
            && draft.note.as_deref().is_none_or(|note| text(note, 1000))
            && document_number(&draft.receipt_number, "GR"),
    )?;
    let mut line_ids = HashSet::new();
    let mut product_ids = HashSet::new();
    for (index, line) in draft.lines.iter().enumerate() {
        amount::<14, true>(line.quantity.as_str())?;
        amount::<15, false>(line.unit_cost.as_str())?;
        require(
            line.line_number.get() as usize == index + 1
                && line_ids.insert(line.receipt_line_id.get())
                && product_ids.insert(line.product_id.get())
                && line.product_display_name.is_none()
                && line.product_is_active,
        )?;
    }
    Ok(())
}

fn validate_sales_draft(draft: &SalesDetail, raw: &str) -> serde_json::Result<()> {
    // The detail DTO understands posted fields. The write result has a
    // narrower allowlist and also requires active references and labels.
    let envelope: Value = serde_json::from_str(raw)?;
    let body = &envelope["data"];
    require(
        draft.status == DocumentStatus::Draft
            && draft.sale_date.as_str() != "0001-01-01"
            && document_number(&draft.sale_number, "SA")
            && ["postedAtUtc", "totalCost", "grossProfit"]
                .iter()
                .all(|field| body.get(field).is_none())
            && body.get("note").is_none_or(|note| {
                note.as_str()
                    .is_some_and(|text_value| text(text_value, 1000))
            })
            && draft.customer_is_active
            && draft.warehouse_is_active
            && draft.employee_is_active
            && [
                &draft.customer_display_name,
                &draft.warehouse_display_name,
                &draft.employee_display_name,
            ]
            .into_iter()
            .all(|label| label.as_deref().is_some_and(|label| text(label, 291))),
    )?;
    let mut ids = HashSet::new();
    let mut sum = 0_i128;
    for (index, line) in draft.lines.iter().enumerate() {
        let wire = &body["lines"][index];
        require(
            line.line_no.get() as usize == index + 1
                && ids.insert(line.sale_line_id.get())
                && line.product_is_active
                && text(&line.unit, 32)
                && !line.unit.trim().is_empty()
                && line
                    .product_display_name
                    .as_deref()
                    .is_some_and(|label| text(label, 291))
                && wire.get("postedUnitCost").is_none()
                && wire.get("costAmount").is_none(),
        )?;
        let quantity = amount::<14, true>(line.qty.as_str())?;
        let price = amount::<15, false>(line.unit_price.as_str())?;
        let reported = amount::<24, false>(line.line_amount.as_str())?;
        // Check consistency of the original result against the pinned codec's
        // half-up revenue rule. This does not compute or adjudicate a write.
        let expected = if line.is_gift {
            0
        } else {
            (quantity * price + 5_000) / 10_000
        };
        require(expected == reported)?;
        sum += reported;
    }
    require(amount::<24, false>(draft.total_amount.as_str())? == sum)
}

pub(crate) fn amount<const DIGITS: usize, const POSITIVE: bool>(
    value: &str,
) -> serde_json::Result<i128> {
    let amount =
        InputDecimal::<DIGITS, POSITIVE>::try_from(value.to_owned()).map_err(|_| invalid())?;
    let (whole, fraction) = amount
        .as_str()
        .split_once('.')
        .unwrap_or((amount.as_str(), ""));
    let whole = whole.parse::<i128>().map_err(|_| invalid())?;
    let fraction = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<i128>().map_err(|_| invalid())? * 10_i128.pow((4 - fraction.len()) as u32)
    };
    Ok(whole * 10_000 + fraction)
}

pub(crate) fn text(value: &str, max_utf16: usize) -> bool {
    !value.contains('\0') && value.encode_utf16().count() <= max_utf16
}

pub(crate) fn document_number(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|digits| {
        digits.len() == 10
            && digits != "0000000000"
            && digits.bytes().all(|digit| digit.is_ascii_digit())
    })
}

#[derive(Debug)]
pub enum RecoveryResult {
    Committed(ResolvedCommit),
    NotExecuted(TerminalEvidence),
    Unknown(UnknownReason),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnknownReason {
    NotObserved,
    Expired,
    Unavailable,
    Indeterminate,
    InvalidResponse,
    WrongProfile,
    Transport(RequestFailure),
}

#[derive(Debug)]
pub struct ResolvedCommit {
    outcome: Box<CommittedOutcome>,
    permit: ReleasePermit,
}

impl ResolvedCommit {
    pub fn outcome(&self) -> &CommittedOutcome {
        &self.outcome
    }

    pub fn into_parts(self) -> (CommittedOutcome, ReleasePermit) {
        (*self.outcome, self.permit)
    }
}

#[derive(Debug)]
pub struct TerminalEvidence {
    identity: Box<BoundJournal>,
    certificate: TerminalCertificate,
}

impl TerminalEvidence {
    pub fn record(&self) -> &PendingWrite {
        &self.identity.record
    }

    pub fn certificate(&self) -> &TerminalCertificate {
        &self.certificate
    }

    /// Release requires a fresh, explicitly obtained, matching authorization
    /// baseline and the same original pending record.
    pub fn authorize(
        &self,
        pending: &PendingWrite,
        baseline: &AuthorizedBaseline,
    ) -> Option<ReleasePermit> {
        if pending != self.record() {
            return None;
        }
        pending.not_executed(self.identity.borrowed(), &self.certificate, baseline)
    }

    pub(crate) fn new(identity: BoundJournal, certificate: TerminalCertificate) -> Self {
        Self {
            identity: Box::new(identity),
            certificate,
        }
    }
}

pub async fn status(
    client: &SessionClient,
    generation: u64,
    record: &PendingWrite,
) -> RecoveryResult {
    if record.protocol() != RecoveryProtocol::Web4 || client.profile() != OperationProfile::Web4 {
        return RecoveryResult::Unknown(UnknownReason::WrongProfile);
    }
    let route = format!("/api/v1/operations/{}", record.operation_id());
    read(client, generation, record, &route, decode_status).await
}

pub(crate) fn decode_status(
    record: &PendingWrite,
    raw: &str,
) -> serde_json::Result<RecoveryResult> {
    require(record.protocol() == RecoveryProtocol::Web4)?;
    let wire: WireStatus = decode_success(raw)?;
    require(
        wire.contract_version.is_none() && wire.actor_user_id.is_none() && wire.terminal.is_none(),
    )?;
    let identity = wire.bind(record)?;
    match (wire.state, wire.outcome) {
        (WireState::Committed, Some(outcome)) => identity.commit(outcome.get()),
        (WireState::ResultExpired, None) => Ok(RecoveryResult::Unknown(UnknownReason::Expired)),
        (WireState::ResultUnavailable, None) => {
            Ok(RecoveryResult::Unknown(UnknownReason::Unavailable))
        }
        _ => Err(invalid()),
    }
}

fn status_headers(record: &PendingWrite) -> HeaderMap {
    HeaderMap::from_iter([
        (
            EPOCH.parse().expect("header name"),
            uuid_header(record.scope().deployment_epoch()),
        ),
        (
            FINGERPRINT.parse().expect("header name"),
            record.fingerprint().parse().expect("validated fingerprint"),
        ),
    ])
}

pub(crate) async fn read(
    client: &SessionClient,
    generation: u64,
    record: &PendingWrite,
    route: &str,
    decoder: impl FnOnce(&PendingWrite, &str) -> serde_json::Result<RecoveryResult>,
) -> RecoveryResult {
    let request = ProtectedRequest {
        headers: status_headers(record),
        ..ProtectedRequest::get(route)
    };
    match client
        .send_scoped_decode(generation, record.scope(), request, |raw| {
            decoder(record, raw)
        })
        .await
    {
        Ok(result) => result,
        Err(error) => RecoveryResult::Unknown(match (error.delivery, error.host_code()) {
            (Delivery::Response(404), Some("Operation.NotObserved")) => UnknownReason::NotObserved,
            (Delivery::Response(410), Some("Operation.ResultExpired")) => UnknownReason::Expired,
            (Delivery::Response(503), Some("Operation.ResultUnavailable")) => {
                UnknownReason::Unavailable
            }
            _ if error.error == ClientError::Protocol => UnknownReason::InvalidResponse,
            _ => UnknownReason::Transport(error),
        }),
    }
}

fn uuid_header(id: Uuid) -> reqwest::header::HeaderValue {
    id.to_string().parse().expect("UUID header")
}

pub(crate) fn invalid() -> serde_json::Error {
    <serde_json::Error as serde::de::Error>::custom("invalid journal response")
}

pub(crate) fn require(test: bool) -> serde_json::Result<()> {
    test.then_some(()).ok_or_else(invalid)
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum WireState {
    Committed,
    ResultExpired,
    ResultUnavailable,
    Indeterminate,
    NotExecuted,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct WireStatus {
    deployment_epoch: String,
    operation_id: String,
    operation_kind: OperationKind,
    method: String,
    route_scope: String,
    #[serde(deserialize_with = "nullable")]
    request_target_id: Option<DocumentId>,
    request_fingerprint: String,
    pub(crate) state: WireState,
    #[serde(deserialize_with = "nullable")]
    pub(crate) outcome: Option<Box<RawValue>>,
    #[serde(default, deserialize_with = "present")]
    pub(crate) contract_version: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub(crate) actor_user_id: Option<PositiveInt32>,
    #[serde(default, deserialize_with = "present")]
    pub(crate) terminal: Option<Option<Box<RawValue>>>,
}

impl WireStatus {
    pub(crate) fn bind(&self, record: &PendingWrite) -> serde_json::Result<BoundJournal> {
        require(self.deployment_epoch == record.scope().deployment_epoch().to_string())?;
        let operation_id = Uuid::parse_str(&self.operation_id).map_err(|_| invalid())?;
        require(self.operation_id == operation_id.to_string())?;
        let identity = BoundJournal {
            record: record.clone(),
            operation_id,
            kind: self.operation_kind,
            method: self.method.clone(),
            route_scope: self.route_scope.clone(),
            target_id: self.request_target_id.as_ref().map(DocumentId::get),
            fingerprint: self.request_fingerprint.clone(),
        };
        require(record.matches_journal(identity.borrowed()))?;
        Ok(identity)
    }
}

#[derive(Debug)]
pub(crate) struct BoundJournal {
    record: PendingWrite,
    operation_id: Uuid,
    kind: OperationKind,
    method: String,
    route_scope: String,
    target_id: Option<i64>,
    fingerprint: String,
}

impl BoundJournal {
    fn borrowed(&self) -> JournalIdentity<'_> {
        JournalIdentity {
            scope: self.record.scope(),
            protocol: self.record.protocol(),
            operation_id: self.operation_id,
            kind: self.kind,
            method: &self.method,
            route_scope: &self.route_scope,
            target_id: self.target_id,
            fingerprint: &self.fingerprint,
        }
    }

    pub(crate) fn commit(&self, raw: &str) -> serde_json::Result<RecoveryResult> {
        let outcome = decode_acknowledgement(&self.record, raw)?;
        let permit = self
            .record
            .committed(self.borrowed(), outcome.document_id())
            .ok_or_else(invalid)?;
        Ok(RecoveryResult::Committed(ResolvedCommit {
            outcome: Box::new(outcome),
            permit,
        }))
    }
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(de)
}

#[cfg(test)]
#[path = "recovery_contract_test.rs"]
mod tests;
