use std::path::PathBuf;

use api_client::{
    auth::{OperationProfile, Phase, SessionClient},
    dto::{
        ReceiptCreateRequest, ReceiptDetail, ReceiptPost, ReceiptPostRequest, ReceiptSaveLine,
        ReceiptUpdateRequest,
    },
    receipt::{FrozenReceiptMutation, ReceiptMutation, ReceiptMutationAck},
    transport::RequestFailure,
    web4::{CommittedOutcome, OriginalOutcome},
};
use client_core::{
    drafts::{DraftBody, DraftId, Scope, StoredDraft},
    receipt::{ReceiptServerBaseline, ReceiptServerLine, ReceiptSubmission, ReceiptSubmissionLine},
    recovery::{OperationKind, PendingWrite, RecoveryProtocol, ReleasePermit},
};

use crate::{
    recovery::{Attempt, DispatchResult, WriteGate},
    storage::{drafts::DraftStore, pending::ReleaseResult},
};

#[derive(Clone)]
pub struct ReceiptWorkflow {
    draft_path: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptAction {
    SaveServer,
    Post,
}

pub enum ReceiptResult {
    Saved(StoredDraft),
    NotSent(Option<RequestFailure>),
    Uncertain {
        record: Box<PendingWrite>,
        error: Option<RequestFailure>,
    },
    Fenced,
    Unavailable,
    InvalidDraft,
}

/// Only constructed after the linked draft transaction has committed.
pub struct DraftSettlement(Box<PendingWrite>);

impl DraftSettlement {
    pub(crate) fn matches(&self, record: &PendingWrite) -> bool {
        self.0.as_ref() == record
    }
}

impl ReceiptWorkflow {
    pub fn new(draft_path: PathBuf) -> Self {
        Self { draft_path }
    }

    pub async fn read_local(&self, scope: Scope, id: DraftId) -> Option<StoredDraft> {
        let path = self.draft_path.clone();
        tokio::task::spawn_blocking(move || {
            DraftStore::open(&path).ok()?.get(&scope, id).ok().flatten()
        })
        .await
        .ok()
        .flatten()
    }

    async fn verify_submission(&self, scope: Scope, expected: StoredDraft) -> bool {
        let path = self.draft_path.clone();
        tokio::task::spawn_blocking(move || {
            DraftStore::open(&path)
                .and_then(|mut store| store.verify_submission(&scope, &expected))
                .unwrap_or(false)
        })
        .await
        .unwrap_or(false)
    }

    /// Each call requires a locally saved revision and an explicit action. A
    /// second stale click may reserve after the first clears, but must check
    /// the revision again inside its own reservation before it can dispatch.
    pub async fn submit(
        &self,
        gate: &WriteGate,
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        stored: StoredDraft,
        action: ReceiptAction,
    ) -> ReceiptResult {
        let protocol = match client.profile() {
            OperationProfile::Web4 => RecoveryProtocol::Web4,
            OperationProfile::Web5 => RecoveryProtocol::Web5,
            OperationProfile::LegacyWeb11 => return ReceiptResult::NotSent(None),
        };
        if !is_current(client, generation, scope) {
            return ReceiptResult::NotSent(None);
        }
        let Some(mutation) = build_mutation(&stored, action) else {
            return ReceiptResult::InvalidDraft;
        };
        let Ok((frozen, prepared)) =
            FrozenReceiptMutation::new(scope.clone(), protocol, Some(stored.draft.id), mutation)
        else {
            return ReceiptResult::InvalidDraft;
        };
        let result = gate
            .execute(prepared, async |permit| {
                if !self.verify_submission(scope.clone(), stored).await {
                    return Attempt::NotSent(None);
                }
                let ack = match frozen.dispatch(permit, client, generation).await {
                    Ok(ack) => ack,
                    Err(error) => return Attempt::from(Err(error)),
                };
                if !is_current(client, generation, scope) {
                    return Attempt::Uncertain(None);
                }
                let baseline = match &ack {
                    ReceiptMutationAck::Draft(detail) => detail_baseline(detail),
                    ReceiptMutationAck::Posted(post) => posted_baseline(post),
                };
                match self.apply(permit.record(), Some(baseline), false).await {
                    Some((settled, proof)) if is_current(client, generation, scope) => {
                        Attempt::DraftAcknowledged(settled, proof)
                    }
                    _ => Attempt::Uncertain(None),
                }
            })
            .await;
        match result {
            DispatchResult::Acknowledged(settled) if is_current(client, generation, scope) => {
                ReceiptResult::Saved(settled)
            }
            DispatchResult::Acknowledged(_) => ReceiptResult::Unavailable,
            DispatchResult::NotSent(error) => ReceiptResult::NotSent(error),
            DispatchResult::Uncertain { record, error } => {
                ReceiptResult::Uncertain { record, error }
            }
            DispatchResult::Fenced => ReceiptResult::Fenced,
            DispatchResult::Unavailable => ReceiptResult::Unavailable,
        }
    }

    /// A committed outcome and its release permit come from decoding and
    /// checking the original journal record. Save the result first. A crash
    /// before release leaves the pending record available for exact recovery.
    pub async fn recover_committed(
        &self,
        gate: &WriteGate,
        client: &SessionClient,
        generation: u64,
        outcome: &CommittedOutcome,
        permit: ReleasePermit,
    ) -> Option<StoredDraft> {
        let record = permit.record();
        if !is_current(client, generation, record.scope()) || outcome.record() != record {
            return None;
        }
        let baseline = match (record.journal_kind()?, outcome.data()) {
            (
                OperationKind::ReceiptCreate | OperationKind::ReceiptUpdate,
                OriginalOutcome::ReceiptDraft(detail),
            ) => detail_baseline(detail),
            (OperationKind::ReceiptPost, OriginalOutcome::ReceiptPosted(post)) => {
                posted_baseline(post)
            }
            _ => return None,
        };
        let (settled, proof) = self.apply(record, Some(baseline), false).await?;
        if !is_current(client, generation, record.scope()) {
            return None;
        }
        let released = gate.release_settled(permit, proof).await.ok()?;
        matches!(released, ReleaseResult::Released).then_some(settled)
    }

    pub(crate) async fn recover_not_executed(
        &self,
        gate: &WriteGate,
        client: &SessionClient,
        generation: u64,
        permit: ReleasePermit,
        detail: Option<&ReceiptDetail>,
    ) -> Option<StoredDraft> {
        let record = permit.record();
        if !is_current(client, generation, record.scope()) {
            return None;
        }
        let (settled, proof) = self
            .apply(record, detail.map(detail_baseline), true)
            .await?;
        if !is_current(client, generation, record.scope()) {
            return None;
        }
        let released = gate.release_settled(permit, proof).await.ok()?;
        matches!(released, ReleaseResult::Released).then_some(settled)
    }

    async fn apply(
        &self,
        record: &PendingWrite,
        baseline: Option<ReceiptServerBaseline>,
        not_executed: bool,
    ) -> Option<(StoredDraft, DraftSettlement)> {
        let path = self.draft_path.clone();
        let record = Box::new(record.clone());
        tokio::task::spawn_blocking(move || {
            let mut store = DraftStore::open(&path).ok()?;
            let settled = if not_executed {
                store
                    .settle_receipt_not_executed(&record, baseline.as_ref())
                    .ok()?
            } else {
                store
                    .commit_receipt_outcome(&record, baseline.as_ref()?)
                    .ok()?
            };
            Some((settled, DraftSettlement(record)))
        })
        .await
        .ok()
        .flatten()
    }
}

fn is_current(client: &SessionClient, generation: u64, scope: &Scope) -> bool {
    let view = client.view();
    view.generation == generation
        && view.scope.as_ref() == Some(scope)
        && view.phase == Phase::Active
}

fn build_mutation(stored: &StoredDraft, action: ReceiptAction) -> Option<ReceiptMutation> {
    let DraftBody::Receipt(receipt) = &stored.draft.body else {
        return None;
    };
    if stored.revision == 0 {
        return None;
    }
    if action == ReceiptAction::Post {
        let Some(ReceiptServerBaseline::Draft {
            receipt_id,
            version,
            ..
        }) = receipt.baseline()
        else {
            return None;
        };
        if !receipt.is_synced() {
            return None;
        }
        let body = ReceiptPostRequest {
            expected_version: version.clone().try_into().ok()?,
        };
        return Some(ReceiptMutation::Post {
            id: *receipt_id,
            body,
        });
    }

    let submission = receipt.validate_submission().ok()?;
    let lines = submission
        .lines
        .into_iter()
        .map(|line| {
            Some(ReceiptSaveLine {
                product_id: line.product_id.try_into().ok()?,
                quantity: line.quantity.try_into().ok()?,
                unit_cost: line.unit_cost.try_into().ok()?,
            })
        })
        .collect::<Option<_>>()?;
    let receipt_date = submission.receipt_date.try_into().ok()?;
    let warehouse_id = submission.warehouse_id.try_into().ok()?;
    let employee_id = submission.employee_id.try_into().ok()?;
    let note = submission.note;
    match receipt.baseline() {
        None => Some(ReceiptMutation::Create(ReceiptCreateRequest {
            receipt_date,
            warehouse_id,
            employee_id,
            note,
            lines,
        })),
        Some(ReceiptServerBaseline::Draft {
            receipt_id,
            version,
            ..
        }) => Some(ReceiptMutation::Update {
            id: *receipt_id,
            body: ReceiptUpdateRequest {
                receipt_date,
                warehouse_id,
                employee_id,
                note,
                lines,
                expected_version: version.clone().try_into().ok()?,
            },
        }),
        Some(ReceiptServerBaseline::Posted { .. }) => None,
    }
}

fn detail_baseline(detail: &ReceiptDetail) -> ReceiptServerBaseline {
    let receipt_id = detail.receipt_id.get();
    if let Some(posted_at) = &detail.posted_at_utc {
        return ReceiptServerBaseline::Posted {
            receipt_id,
            posted_at_utc: posted_at.as_str().to_owned(),
        };
    }

    ReceiptServerBaseline::Draft {
        receipt_id,
        version: detail.version.as_str().to_owned(),
        submission: ReceiptSubmission {
            receipt_date: detail.receipt_date.as_str().to_owned(),
            warehouse_id: detail.warehouse_id.get(),
            employee_id: detail.employee_id.get(),
            note: detail.note.clone(),
            lines: detail
                .lines
                .iter()
                .map(|line| ReceiptSubmissionLine {
                    product_id: line.product_id.get(),
                    quantity: line.quantity.as_str().to_owned(),
                    unit_cost: line.unit_cost.as_str().to_owned(),
                })
                .collect(),
        },
        lines: detail
            .lines
            .iter()
            .map(|line| ReceiptServerLine {
                product_id: line.product_id.get(),
                receipt_line_id: line.receipt_line_id.get(),
            })
            .collect(),
    }
}

fn posted_baseline(post: &ReceiptPost) -> ReceiptServerBaseline {
    ReceiptServerBaseline::Posted {
        receipt_id: post.receipt_id.get(),
        posted_at_utc: post.posted_at_utc.as_str().to_owned(),
    }
}
