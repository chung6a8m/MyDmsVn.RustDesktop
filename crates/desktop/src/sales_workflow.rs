use std::path::PathBuf;

use api_client::{
    auth::SessionClient,
    dto::{
        DocumentStatus, SalesCreateRequest, SalesDetail, SalesDetailLine, SalesPost,
        SalesPostRequest, SalesSaveLine, SalesUpdateRequest,
    },
    sales::{self, FrozenSalesMutation, SalesListQuery, SalesMutation, SalesMutationAck},
    web4::{CommittedOutcome, OriginalOutcome, RecoveryResult},
    web5::{self, TerminalEvidence},
};
use client_core::{
    drafts::{DraftBody, DraftId, Scope, StoredDraft},
    recovery::{AuthorizedBaseline, OperationKind, PendingWrite, ReleasePermit},
    sales::{
        SalesPostedDetail, SalesServerBaseline, SalesServerLine, SalesSubmission,
        SalesSubmissionLine,
    },
};
use serde_json::Value;

use crate::{
    document_workflow::{DocumentSession, LocalDocuments},
    recovery::{Attempt, WriteGate},
};

pub use crate::document_workflow::{DocumentAction as SalesAction, DocumentResult as SalesResult};

#[derive(Clone)]
pub struct SalesWorkflow(LocalDocuments);

pub enum SalesTerminalConfirmation {
    Settled(StoredDraft),
    ReviewAgain(TerminalEvidence, Value),
    StillFenced,
}

impl SalesWorkflow {
    pub fn new(path: PathBuf) -> Self {
        Self(LocalDocuments(path))
    }

    pub async fn read_local(&self, scope: Scope, id: DraftId) -> Option<StoredDraft> {
        self.0.read(scope, id).await
    }

    /// Replace a locally saved Sales editor only after the user has chosen
    /// the reviewed server draft and that exact version is still authorized.
    pub async fn adopt_reviewed_draft(
        &self,
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        expected: StoredDraft,
    ) -> Option<StoredDraft> {
        let session = DocumentSession {
            client,
            generation,
            scope,
        };
        let DraftBody::Sales(draft) = &expected.draft.body else {
            return None;
        };
        let baseline @ SalesServerBaseline::Draft { sale_id, .. } = draft.baseline()? else {
            return None;
        };
        if !session.is_current() {
            return None;
        }
        let detail = sales::get(client, generation, scope, *sale_id).await.ok()?;
        let current = detail_baseline(&detail)?;
        if &current != baseline || !session.is_current() {
            return None;
        }
        let owner = scope.clone();
        let stored = self
            .0
            .call(move |store| store.adopt_sales_baseline(&owner, &expected, &current))
            .await?;
        session.is_current().then_some(stored)
    }

    pub async fn submit(
        &self,
        gate: &WriteGate,
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        stored: StoredDraft,
        action: SalesAction,
    ) -> SalesResult {
        let session = DocumentSession {
            client,
            generation,
            scope,
        };
        let Some(protocol) = session.protocol() else {
            return SalesResult::NotSent(None);
        };
        let Some(mutation) = build_mutation(&stored, action) else {
            return SalesResult::InvalidDraft;
        };
        let Ok((frozen, prepared)) =
            FrozenSalesMutation::new(scope.clone(), protocol, Some(stored.draft.id), mutation)
        else {
            return SalesResult::InvalidDraft;
        };
        let result = gate
            .execute(prepared, async |permit| {
                let record = permit.record().clone();
                // Capture the exact LineId order before dispatch. A later edit or
                // reorder cannot reassign new server IDs to different draft lines.
                if self
                    .0
                    .call(move |store| store.capture_sales_dispatch(&record, &stored))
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
                    SalesMutationAck::Draft(detail) => detail_baseline(detail),
                    SalesMutationAck::Posted(post) => posted_baseline(session, post).await,
                };
                let Some(baseline) = baseline else {
                    return Attempt::Uncertain(None);
                };
                if !session.is_current() {
                    return Attempt::Uncertain(None);
                }
                let settled = self
                    .0
                    .settle(permit.record(), move |store, record| {
                        store.commit_sales_outcome(record, &baseline)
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

    pub async fn recover_committed(
        &self,
        gate: &WriteGate,
        client: &SessionClient,
        generation: u64,
        outcome: &CommittedOutcome,
        permit: ReleasePermit,
    ) -> Option<StoredDraft> {
        let record = permit.record();
        let session = DocumentSession {
            client,
            generation,
            scope: outcome.record().scope(),
        };
        if !session.is_current() || outcome.record() != record {
            return None;
        }
        let baseline = match (record.journal_kind()?, outcome.data()) {
            (
                OperationKind::SalesCreate | OperationKind::SalesUpdate,
                OriginalOutcome::SalesDraft(detail),
            ) => detail_baseline(detail),
            (OperationKind::SalesPost, OriginalOutcome::SalesPosted(post)) => {
                posted_baseline(session, post).await
            }
            _ => None,
        }?;
        self.0
            .release(gate, session, permit, move |store, record| {
                store.commit_sales_outcome(record, &baseline)
            })
            .await
    }

    /// Read-only review of the exact Sale or an authorized collection for Create.
    pub async fn review_baseline(
        client: &SessionClient,
        generation: u64,
        record: &PendingWrite,
    ) -> Option<Value> {
        let scope = record.scope();
        let session = DocumentSession {
            client,
            generation,
            scope,
        };
        if !session.is_current() {
            return None;
        }
        let data = match record.journal_kind()? {
            OperationKind::SalesCreate => {
                let rows = sales::list(
                    client,
                    generation,
                    scope,
                    SalesListQuery {
                        page_size: 1,
                        ..Default::default()
                    },
                )
                .await
                .ok()?;
                serde_json::to_value(rows).ok()?
            }
            OperationKind::SalesUpdate | OperationKind::SalesPost => {
                let detail = sales::get(client, generation, scope, record.target_id()?)
                    .await
                    .ok()?;
                serde_json::to_value(detail).ok()?
            }
            _ => return None,
        };
        session.is_current().then_some(data)
    }

    /// Call only after the user reviewed the authorized read and confirmed.
    /// Re-fetch both inputs so an old certificate or server view cannot unlock.
    pub async fn confirm_not_executed(
        &self,
        gate: &WriteGate,
        client: &SessionClient,
        generation: u64,
        reviewed: &TerminalEvidence,
        displayed: &Value,
    ) -> SalesTerminalConfirmation {
        let record = reviewed.record();
        let Some(
            kind @ (OperationKind::SalesCreate
            | OperationKind::SalesUpdate
            | OperationKind::SalesPost),
        ) = record.journal_kind()
        else {
            return SalesTerminalConfirmation::StillFenced;
        };
        let scope = record.scope();
        let session = DocumentSession {
            client,
            generation,
            scope,
        };
        let RecoveryResult::NotExecuted(terminal) = web5::resolve(client, generation, record).await
        else {
            return SalesTerminalConfirmation::StillFenced;
        };
        if terminal.certificate() != reviewed.certificate() {
            return SalesTerminalConfirmation::StillFenced;
        }
        let Some(fresh) = Self::review_baseline(client, generation, record).await else {
            return SalesTerminalConfirmation::StillFenced;
        };
        if &fresh != displayed {
            return SalesTerminalConfirmation::ReviewAgain(terminal, fresh);
        }
        let Some(permit) = AuthorizedBaseline::verified(
            record,
            terminal.certificate(),
            scope,
            kind,
            record.target_id(),
        )
        .and_then(|baseline| terminal.authorize(record, &baseline)) else {
            return SalesTerminalConfirmation::StillFenced;
        };
        let baseline = if record.target_id().is_some() {
            let Ok(detail) = serde_json::from_value::<SalesDetail>(fresh) else {
                return SalesTerminalConfirmation::StillFenced;
            };
            let Some(baseline) = detail_baseline(&detail) else {
                return SalesTerminalConfirmation::StillFenced;
            };
            Some(baseline)
        } else {
            None
        };
        match self
            .0
            .release(gate, session, permit, move |store, record| {
                store.settle_sales_not_executed(record, baseline.as_ref())
            })
            .await
        {
            Some(stored) => SalesTerminalConfirmation::Settled(stored),
            None => SalesTerminalConfirmation::StillFenced,
        }
    }
}

fn build_mutation(stored: &StoredDraft, action: SalesAction) -> Option<SalesMutation> {
    let DraftBody::Sales(sale) = &stored.draft.body else {
        return None;
    };
    if stored.revision == 0 {
        return None;
    }
    if action == SalesAction::Post {
        let Some(SalesServerBaseline::Draft {
            sale_id, version, ..
        }) = sale.baseline()
        else {
            return None;
        };
        return sale.is_synced().then_some(SalesMutation::Post {
            id: *sale_id,
            body: SalesPostRequest {
                expected_version: version.clone().try_into().ok()?,
            },
        });
    }
    let SalesSubmission {
        sale_date,
        customer_id,
        warehouse_id,
        employee_id,
        note,
        lines,
    } = sale.validate_submission().ok()?;
    let sale_date = sale_date.try_into().ok()?;
    let customer_id = customer_id.try_into().ok()?;
    let warehouse_id = warehouse_id.try_into().ok()?;
    let employee_id = employee_id.try_into().ok()?;
    let lines = lines
        .into_iter()
        .map(|line| {
            Some(SalesSaveLine {
                sale_line_id: line.sale_line_id.to_string().try_into().ok()?,
                product_id: line.product_id.try_into().ok()?,
                qty: line.qty.try_into().ok()?,
                unit_price: line.unit_price.try_into().ok()?,
                is_gift: line.is_gift,
            })
        })
        .collect::<Option<_>>()?;
    match sale.baseline() {
        None => Some(SalesMutation::Create(SalesCreateRequest {
            sale_date,
            customer_id,
            warehouse_id,
            employee_id,
            note,
            lines,
        })),
        Some(SalesServerBaseline::Draft {
            sale_id, version, ..
        }) => Some(SalesMutation::Update {
            id: *sale_id,
            body: SalesUpdateRequest {
                sale_date,
                customer_id,
                warehouse_id,
                employee_id,
                note,
                lines,
                expected_version: version.clone().try_into().ok()?,
            },
        }),
        Some(SalesServerBaseline::Posted { .. }) => None,
    }
}

fn detail_baseline(detail: &SalesDetail) -> Option<SalesServerBaseline> {
    let sale_id = detail.sale_id.get();
    let version = detail.version.as_str().to_owned();
    if detail.status == DocumentStatus::Posted {
        return Some(SalesServerBaseline::Posted {
            sale_id,
            version,
            posted_at_utc: detail.posted_at_utc.as_ref()?.as_str().to_owned(),
            detail: Some(posted_detail(detail)?),
        });
    }
    Some(SalesServerBaseline::Draft {
        sale_id,
        sale_number: detail.sale_number.clone(),
        version,
        submission: SalesSubmission {
            sale_date: detail.sale_date.as_str().to_owned(),
            customer_id: detail.customer_id.get(),
            warehouse_id: detail.warehouse_id.get(),
            employee_id: detail.employee_id.get(),
            note: detail.note.clone(),
            lines: detail
                .lines
                .iter()
                .map(|line| SalesSubmissionLine {
                    sale_line_id: line.sale_line_id.get(),
                    product_id: line.product_id.get(),
                    qty: fixed_four(line.qty.as_str()),
                    unit_price: fixed_four(line.unit_price.as_str()),
                    is_gift: line.is_gift,
                })
                .collect(),
        },
        total_amount: detail.total_amount.as_str().to_owned(),
        lines: detail.lines.iter().map(server_line).collect(),
    })
}

async fn posted_baseline(
    session: DocumentSession<'_>,
    post: &SalesPost,
) -> Option<SalesServerBaseline> {
    let sale_id = post.sale_id.get();
    let detail = sales::get(session.client, session.generation, session.scope, sale_id)
        .await
        .ok()
        .filter(|detail| {
            detail.status == DocumentStatus::Posted
                && detail.version == post.version
                && detail.posted_at_utc.as_ref() == Some(&post.posted_at_utc)
        })
        .as_ref()
        .and_then(posted_detail);
    session.is_current().then_some(SalesServerBaseline::Posted {
        sale_id,
        version: post.version.as_str().to_owned(),
        posted_at_utc: post.posted_at_utc.as_str().to_owned(),
        detail,
    })
}

fn posted_detail(detail: &SalesDetail) -> Option<SalesPostedDetail> {
    Some(SalesPostedDetail {
        sale_number: detail.sale_number.clone(),
        total_amount: detail.total_amount.as_str().to_owned(),
        total_cost: detail.total_cost.as_ref()?.as_str().to_owned(),
        gross_profit: detail.gross_profit.as_ref()?.as_str().to_owned(),
        lines: detail.lines.iter().map(server_line).collect(),
    })
}

fn server_line(line: &SalesDetailLine) -> SalesServerLine {
    SalesServerLine {
        sale_line_id: line.sale_line_id.get(),
        product_id: line.product_id.get(),
        unit: line.unit.clone(),
        line_amount: line.line_amount.as_str().to_owned(),
        posted_unit_cost: line
            .posted_unit_cost
            .as_ref()
            .map(|value| value.as_str().to_owned()),
        cost_amount: line
            .cost_amount
            .as_ref()
            .map(|value| value.as_str().to_owned()),
    }
}

fn fixed_four(value: &str) -> String {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    format!("{whole}.{fraction:0<4}")
}
