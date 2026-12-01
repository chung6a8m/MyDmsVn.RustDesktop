use std::path::PathBuf;

use api_client::{
    auth::SessionClient,
    dto::{
        ReceiptCreateRequest, ReceiptDetail, ReceiptPost, ReceiptPostRequest, ReceiptSaveLine,
        ReceiptUpdateRequest,
    },
    receipt::{FrozenReceiptMutation, ReceiptMutation, ReceiptMutationAck},
    web4::{CommittedOutcome, OriginalOutcome},
};
use client_core::{
    drafts::{DraftBody, DraftId, Scope, StoredDraft},
    receipt::{ReceiptServerBaseline, ReceiptServerLine, ReceiptSubmission, ReceiptSubmissionLine},
    recovery::{OperationKind, ReleasePermit},
};

use crate::{
    document_workflow::{DocumentSession, LocalDocuments},
    recovery::{Attempt, WriteGate},
};

pub use crate::document_workflow::{
    DocumentAction as ReceiptAction, DocumentResult as ReceiptResult,
};

#[derive(Clone)]
pub struct ReceiptWorkflow(LocalDocuments);

impl ReceiptWorkflow {
    pub fn new(draft_path: PathBuf) -> Self {
        Self(LocalDocuments(draft_path))
    }

    pub async fn read_local(&self, scope: Scope, id: DraftId) -> Option<StoredDraft> {
        self.0.read(scope, id).await
    }

    /// A new click must verify its exact saved revision again after reservation.
    pub async fn submit(
        &self,
        gate: &WriteGate,
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        stored: StoredDraft,
        action: ReceiptAction,
    ) -> ReceiptResult {
        let session = DocumentSession {
            client,
            generation,
            scope,
        };
        let Some(protocol) = session.protocol() else {
            return ReceiptResult::NotSent(None);
        };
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
                let scope = scope.clone();
                if self
                    .0
                    .call(move |store| store.verify_submission(&scope, &stored))
                    .await
                    != Some(true)
                {
                    return Attempt::NotSent(None);
                }
                let ack = match frozen.dispatch(permit, client, generation).await {
                    Ok(ack) => ack,
                    Err(error) => return Attempt::from(Err(error)),
                };
                if !session.is_current() {
                    return Attempt::Uncertain(None);
                }
                let baseline = match &ack {
                    ReceiptMutationAck::Draft(detail) => detail_baseline(detail),
                    ReceiptMutationAck::Posted(post) => posted_baseline(post),
                };
                let settled = self
                    .0
                    .settle(permit.record(), move |store, record| {
                        store.commit_receipt_outcome(record, &baseline)
                    })
                    .await;
                match settled {
                    Some((saved, proof)) if session.is_current() => {
                        Attempt::DraftAcknowledged(saved, proof)
                    }
                    _ => Attempt::Uncertain(None),
                }
            })
            .await;
        session.result(result)
    }

    /// Apply the original typed result before the fence can be released.
    pub async fn recover_committed(
        &self,
        gate: &WriteGate,
        client: &SessionClient,
        generation: u64,
        outcome: &CommittedOutcome,
        permit: ReleasePermit,
    ) -> Option<StoredDraft> {
        let record = permit.record();
        if outcome.record() != record {
            return None;
        }
        let session = DocumentSession {
            client,
            generation,
            scope: outcome.record().scope(),
        };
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
        self.0
            .release(gate, session, permit, move |store, record| {
                store.commit_receipt_outcome(record, &baseline)
            })
            .await
    }

    pub(crate) async fn recover_not_executed(
        &self,
        gate: &WriteGate,
        client: &SessionClient,
        generation: u64,
        permit: ReleasePermit,
        detail: Option<&ReceiptDetail>,
    ) -> Option<StoredDraft> {
        let scope = permit.record().scope().clone();
        let session = DocumentSession {
            client,
            generation,
            scope: &scope,
        };
        let baseline = detail.map(detail_baseline);
        self.0
            .release(gate, session, permit, move |store, record| {
                store.settle_receipt_not_executed(record, baseline.as_ref())
            })
            .await
    }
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
