use std::{path::Path, time::Duration};

use client_core::{
    drafts::{Draft, DraftBody, DraftId, Scope, StoredDraft},
    receipt::{ReceiptServerBaseline, ReceiptSettlement},
    recovery::{OperationKind, PendingWrite, RecoveryProtocol},
    sales::{SalesDraft, SalesLineBinding, SalesServerBaseline, SalesSettlement},
};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

const VERSION: i64 = 3;
const SETTLEMENT_SCHEMA: &str = "CREATE TABLE receipt_settlements (
    origin TEXT NOT NULL,
    deployment_epoch TEXT NOT NULL,
    actor INTEGER NOT NULL,
    draft_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    operation_kind TEXT NOT NULL,
    target_id INTEGER,
    fingerprint TEXT NOT NULL,
    committed INTEGER NOT NULL CHECK(committed IN (0, 1)),
    baseline TEXT NOT NULL,
    PRIMARY KEY (origin, deployment_epoch, actor, draft_id, operation_id),
    FOREIGN KEY (origin, deployment_epoch, actor, draft_id)
        REFERENCES drafts (origin, deployment_epoch, actor, draft_id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;";
const SALES_CAPTURE_SCHEMA: &str = "CREATE TABLE sales_dispatch (
    origin TEXT NOT NULL,
    deployment_epoch TEXT NOT NULL,
    actor INTEGER NOT NULL,
    draft_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    operation_kind TEXT NOT NULL,
    target_id INTEGER,
    fingerprint TEXT NOT NULL,
    line_identities TEXT NOT NULL,
    PRIMARY KEY (origin, deployment_epoch, actor, draft_id),
    FOREIGN KEY (origin, deployment_epoch, actor, draft_id)
        REFERENCES drafts (origin, deployment_epoch, actor, draft_id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;";

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Payload(serde_json::Error),
    UnsupportedSchema(i64),
    InvalidDraft,
    InvalidSettlement,
    DeletionFenced,
    RevisionConflict,
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sql(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Payload(error)
    }
}

pub struct DraftStore {
    connection: Connection,
}

impl DraftStore {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(2))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.pragma_update(None, "synchronous", "FULL")?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            VERSION => {}
            0 => {
                transaction.execute_batch(
                    "CREATE TABLE drafts (
                        origin TEXT NOT NULL,
                        deployment_epoch TEXT NOT NULL,
                        actor INTEGER NOT NULL CHECK (actor > 0),
                        draft_id TEXT NOT NULL,
                        revision INTEGER NOT NULL CHECK (revision > 0),
                        body TEXT NOT NULL,
                        PRIMARY KEY (origin, deployment_epoch, actor, draft_id)
                    ) STRICT, WITHOUT ROWID;",
                )?;
            }
            1 | 2 => {}
            _ => return Err(Error::UnsupportedSchema(version)),
        }
        if version < 2 {
            transaction.execute_batch(SETTLEMENT_SCHEMA)?;
        }
        if version < VERSION {
            transaction.execute_batch(
                &SETTLEMENT_SCHEMA.replace("receipt_settlements", "sales_settlements"),
            )?;
            transaction.execute_batch(SALES_CAPTURE_SCHEMA)?;
            transaction.pragma_update(None, "user_version", VERSION)?;
        }
        transaction.commit()?;
        Ok(Self { connection })
    }

    pub fn restore(&self, scope: &Scope) -> Result<Vec<StoredDraft>, Error> {
        let mut statement = self.connection.prepare(
            "SELECT draft_id, revision, body FROM drafts
             WHERE origin = ? AND deployment_epoch = ? AND actor = ?
             ORDER BY draft_id",
        )?;
        let mut rows = statement.query(params![
            scope.origin(),
            scope.deployment_epoch().to_string(),
            scope.actor(),
        ])?;
        let mut drafts = Vec::new();
        while let Some(row) = rows.next()? {
            drafts.push(decode(row)?);
        }
        Ok(drafts)
    }

    pub fn get(&self, scope: &Scope, id: DraftId) -> Result<Option<StoredDraft>, Error> {
        get(&self.connection, scope, id)
    }

    /// Call after acquiring the durable write fence, so a concurrent delete
    /// cannot remove the captured draft after this check succeeds.
    pub fn verify_submission(
        &mut self,
        scope: &Scope,
        expected: &StoredDraft,
    ) -> Result<bool, Error> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let matches = get(&transaction, scope, expected.draft.id)?.as_ref() == Some(expected);
        transaction.commit()?;
        Ok(matches)
    }

    pub fn save(
        &mut self,
        scope: &Scope,
        draft: &Draft,
        expected_revision: u64,
    ) -> Result<u64, Error> {
        if !draft.is_valid() {
            return Err(Error::InvalidDraft);
        }
        let expected_revision =
            i64::try_from(expected_revision).map_err(|_| Error::RevisionConflict)?;
        let revision = expected_revision
            .checked_add(1)
            .ok_or(Error::RevisionConflict)?;
        let body = serde_json::to_string(&draft.body)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get(&transaction, scope, draft.id)?;
        if !same_durable_state(
            current.as_ref().map(|stored| &stored.draft.body),
            &draft.body,
        ) {
            return Err(Error::RevisionConflict);
        }
        let changes = if expected_revision == 0 {
            transaction.execute(
                "INSERT INTO drafts (origin, deployment_epoch, actor, draft_id, revision, body)
                 VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
                params![
                    scope.origin(),
                    scope.deployment_epoch().to_string(),
                    scope.actor(),
                    draft.id.as_uuid().to_string(),
                    revision,
                    body,
                ],
            )?
        } else {
            transaction.execute(
                "UPDATE drafts SET revision = ?, body = ?
                 WHERE origin = ? AND deployment_epoch = ? AND actor = ? AND draft_id = ?
                   AND revision = ?",
                params![
                    revision,
                    body,
                    scope.origin(),
                    scope.deployment_epoch().to_string(),
                    scope.actor(),
                    draft.id.as_uuid().to_string(),
                    expected_revision,
                ],
            )?
        };
        if changes != 1 {
            return Err(Error::RevisionConflict);
        }
        transaction.commit()?;
        Ok(revision as u64)
    }

    /// Persist the original authenticated Receipt result before releasing the
    /// pending fence. Recovery can repeat this after a crash between commits.
    pub fn commit_receipt_outcome(
        &mut self,
        record: &PendingWrite,
        baseline: &ReceiptServerBaseline,
    ) -> Result<StoredDraft, Error> {
        self.settle_receipt(record, Some(baseline), true)
    }

    /// Capture stable editor identities in the original order after the global
    /// write reservation commits and before permitting the HTTP attempt.
    pub fn capture_sales_dispatch(
        &mut self,
        record: &PendingWrite,
        expected: &StoredDraft,
    ) -> Result<bool, Error> {
        let key = SalesOperation::new(record)?;
        if key.draft_id != expected.draft.id {
            return Ok(false);
        }
        let DraftBody::Sales(sales) = &expected.draft.body else {
            return Ok(false);
        };
        if !matches_sales_target(sales, record.target_id())
            || (key.kind == OperationKind::SalesPost && !sales.is_synced())
            || (key.kind != OperationKind::SalesPost && sales.validate_submission().is_err())
        {
            return Ok(false);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if get(&transaction, record.scope(), key.draft_id)?.as_ref() != Some(expected) {
            return Ok(false);
        }
        let encoded = serde_json::to_string(&sales.captured_line_identities())?;
        let changed = transaction.execute(
            "INSERT INTO sales_dispatch (origin, deployment_epoch, actor, draft_id, operation_id,
                 operation_kind, target_id, fingerprint, line_identities) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(origin, deployment_epoch, actor, draft_id) DO UPDATE SET
                 operation_id = excluded.operation_id, operation_kind = excluded.operation_kind,
                 target_id = excluded.target_id, fingerprint = excluded.fingerprint,
                 line_identities = excluded.line_identities
             WHERE sales_dispatch.operation_id != excluded.operation_id",
            params![key.origin, key.epoch, key.actor, key.draft_key, key.operation, key.kind.as_str(), record.target_id(), record.fingerprint(), encoded],
        )?;
        let captured = changed == 1 || key.captured(&transaction)?.as_ref() == Some(&encoded);
        transaction.commit()?;
        Ok(captured)
    }

    pub fn commit_sales_outcome(
        &mut self,
        record: &PendingWrite,
        baseline: &SalesServerBaseline,
    ) -> Result<StoredDraft, Error> {
        self.settle_sales(record, Some(baseline), true)
    }

    pub fn settle_sales_not_executed(
        &mut self,
        record: &PendingWrite,
        baseline: Option<&SalesServerBaseline>,
    ) -> Result<StoredDraft, Error> {
        if record.protocol() != RecoveryProtocol::Web5 {
            return Err(Error::InvalidSettlement);
        }
        self.settle_sales(record, baseline, false)
    }

    /// Apply the user's explicit decision to replace the edit buffer after
    /// an authorized Sales Draft was reviewed and revalidated by the caller.
    pub fn adopt_sales_baseline(
        &mut self,
        scope: &Scope,
        expected: &StoredDraft,
        reviewed: &SalesServerBaseline,
    ) -> Result<StoredDraft, Error> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = expected.draft.id;
        if get(&transaction, scope, id)?.as_ref() != Some(expected) {
            return Err(Error::RevisionConflict);
        }
        let DraftBody::Sales(current) = &expected.draft.body else {
            return Err(Error::InvalidSettlement);
        };
        let adopted = current
            .adopt_reviewed_baseline(reviewed)
            .ok_or(Error::InvalidSettlement)?;
        if &adopted == current.as_ref() {
            transaction.commit()?;
            return Ok(expected.clone());
        }
        let draft = Draft {
            id,
            body: DraftBody::Sales(Box::new(adopted)),
        };
        let original = i64::try_from(expected.revision).map_err(|_| Error::RevisionConflict)?;
        let revision = original.checked_add(1).ok_or(Error::RevisionConflict)?;
        let changed = transaction.execute(
            "UPDATE drafts SET revision = ?, body = ? WHERE origin = ? AND deployment_epoch = ? AND actor = ? AND draft_id = ? AND revision = ?",
            params![revision, serde_json::to_string(&draft.body)?, scope.origin(), scope.deployment_epoch().to_string(), scope.actor(), id.as_uuid().to_string(), original],
        )?;
        if changed != 1 {
            return Err(Error::RevisionConflict);
        }
        transaction.commit()?;
        Ok(StoredDraft {
            draft,
            revision: revision as u64,
        })
    }

    fn settle_sales(
        &mut self,
        record: &PendingWrite,
        baseline: Option<&SalesServerBaseline>,
        committed: bool,
    ) -> Result<StoredDraft, Error> {
        let key = SalesOperation::new(record)?;
        if !sales_settlement_shape(key.kind, record.target_id(), baseline, committed) {
            return Err(Error::InvalidSettlement);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut stored =
            get(&transaction, record.scope(), key.draft_id)?.ok_or(Error::InvalidSettlement)?;
        let DraftBody::Sales(sales) = &mut stored.draft.body else {
            return Err(Error::InvalidSettlement);
        };
        let settlement = SalesSettlement {
            operation_id: record.operation_id(),
            committed,
        };
        let mut retry = false;
        let previous = key.previous(&transaction, committed)?;
        if let Some(previous) = previous {
            match sales_settlement_retry(previous.as_ref(), baseline, committed)? {
                SettlementRetry::Unchanged => {
                    transaction.commit()?;
                    return Ok(stored);
                }
                SettlementRetry::Refresh if sales.last_settled() == Some(settlement) => {
                    retry = true
                }
                SettlementRetry::Refresh => return Err(Error::InvalidSettlement),
            }
        }
        let bindings = if retry {
            None
        } else {
            if !matches_sales_target(sales, record.target_id()) {
                return Err(Error::InvalidSettlement);
            }
            if committed {
                let encoded = key
                    .captured(&transaction)?
                    .ok_or(Error::InvalidSettlement)?;
                let captured: Vec<SalesLineBinding> = serde_json::from_str(&encoded)?;
                match baseline {
                    Some(SalesServerBaseline::Draft { lines, .. }) => {
                        Some(assigned_sales_lines(sales, &captured, lines)?)
                    }
                    Some(SalesServerBaseline::Posted { .. }) => None,
                    None => return Err(Error::InvalidSettlement),
                }
            } else {
                None
            }
        };
        sales.set_settlement(baseline.cloned(), settlement, bindings);
        if !stored.draft.is_valid() {
            return Err(Error::InvalidSettlement);
        }
        let original = i64::try_from(stored.revision).map_err(|_| Error::RevisionConflict)?;
        let revision = original.checked_add(1).ok_or(Error::RevisionConflict)?;
        let changed = transaction.execute(
            "UPDATE drafts SET revision = ?, body = ?
             WHERE origin = ? AND deployment_epoch = ? AND actor = ? AND draft_id = ? AND revision = ?",
            params![revision, serde_json::to_string(&stored.draft.body)?, key.origin, key.epoch, key.actor, key.draft_key, original],
        )?;
        if changed != 1 {
            return Err(Error::RevisionConflict);
        }
        transaction.execute(
            "INSERT INTO sales_settlements (origin, deployment_epoch, actor, draft_id, operation_id,
               operation_kind, target_id, fingerprint, committed, baseline) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(origin, deployment_epoch, actor, draft_id, operation_id) DO UPDATE SET baseline = excluded.baseline",
            params![key.origin, key.epoch, key.actor, key.draft_key, key.operation, key.kind.as_str(), record.target_id(), record.fingerprint(), committed, serde_json::to_string(&baseline)?],
        )?;
        transaction.execute(
            "DELETE FROM sales_dispatch WHERE origin = ? AND deployment_epoch = ? AND actor = ? AND draft_id = ? AND operation_id = ?",
            params![key.origin, key.epoch, key.actor, key.draft_key, key.operation],
        )?;
        transaction.commit()?;
        stored.revision = revision as u64;
        Ok(stored)
    }

    /// Persist the current authorized baseline after a verified WEB5 terminal
    /// decision, without replacing the user's edit buffer.
    pub fn settle_receipt_not_executed(
        &mut self,
        record: &PendingWrite,
        baseline: Option<&ReceiptServerBaseline>,
    ) -> Result<StoredDraft, Error> {
        if record.protocol() != RecoveryProtocol::Web5 {
            return Err(Error::InvalidSettlement);
        }
        self.settle_receipt(record, baseline, false)
    }

    fn settle_receipt(
        &mut self,
        record: &PendingWrite,
        baseline: Option<&ReceiptServerBaseline>,
        committed: bool,
    ) -> Result<StoredDraft, Error> {
        let id = record.draft_id().ok_or(Error::InvalidSettlement)?;
        let kind = record.journal_kind().ok_or(Error::InvalidSettlement)?;
        if !settlement_shape(kind, record.target_id(), baseline, committed) {
            return Err(Error::InvalidSettlement);
        }
        let scope = record.scope();
        let origin = scope.origin();
        let epoch = scope.deployment_epoch().to_string();
        let actor = scope.actor();
        let stored_id = id.as_uuid().to_string();
        let operation = record.operation_id().to_string();
        let encoded_baseline = serde_json::to_string(&baseline)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut stored = get(&transaction, scope, id)?.ok_or(Error::InvalidSettlement)?;
        let previous = transaction.query_row(
            "SELECT operation_kind, target_id, fingerprint, committed, baseline
             FROM receipt_settlements
             WHERE origin = ? AND deployment_epoch = ? AND actor = ? AND draft_id = ? AND operation_id = ?",
            params![origin, epoch, actor, stored_id, operation],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?, row.get::<_, String>(2)?, row.get(3)?, row.get::<_, String>(4)?)),
        ).optional()?;
        let settlement = ReceiptSettlement {
            operation_id: record.operation_id(),
            committed,
        };
        if let Some((previous_kind, target, fingerprint, previous_committed, previous_baseline)) =
            previous
        {
            if (
                previous_kind.as_str(),
                target,
                fingerprint.as_str(),
                previous_committed,
            ) != (
                kind.as_str(),
                record.target_id(),
                record.fingerprint(),
                committed,
            ) {
                return Err(Error::InvalidSettlement);
            }
            if previous_baseline == encoded_baseline {
                transaction.commit()?;
                return Ok(stored);
            }
            // The original outcome of a commit is immutable. A repeated
            // terminal check reads current state, which can still change.
            if committed
                || !matches!(&stored.draft.body, DraftBody::Receipt(receipt) if receipt.last_settled() == Some(settlement))
            {
                return Err(Error::InvalidSettlement);
            }
        }
        let DraftBody::Receipt(receipt) = &mut stored.draft.body else {
            return Err(Error::InvalidSettlement);
        };
        match (record.target_id(), receipt.baseline()) {
            (None, None) => {}
            (Some(target), Some(ReceiptServerBaseline::Draft { receipt_id, .. }))
                if target == *receipt_id => {}
            _ => return Err(Error::InvalidSettlement),
        }
        receipt.set_settlement(baseline.cloned(), settlement);
        let original = i64::try_from(stored.revision).map_err(|_| Error::RevisionConflict)?;
        let revision = original.checked_add(1).ok_or(Error::RevisionConflict)?;
        let changed = transaction.execute(
            "UPDATE drafts SET revision = ?, body = ?
             WHERE origin = ? AND deployment_epoch = ? AND actor = ? AND draft_id = ? AND revision = ?",
            params![revision, serde_json::to_string(&stored.draft.body)?, origin, epoch, actor, stored_id, original],
        )?;
        if changed != 1 {
            return Err(Error::RevisionConflict);
        }
        transaction.execute(
            "INSERT INTO receipt_settlements (origin, deployment_epoch, actor, draft_id, operation_id,
                       operation_kind, target_id, fingerprint, committed, baseline)
              VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(origin, deployment_epoch, actor, draft_id, operation_id)
             DO UPDATE SET baseline = excluded.baseline",
            params![origin, epoch, actor, stored_id, operation, kind.as_str(), record.target_id(), record.fingerprint(), committed, encoded_baseline],
        )?;
        transaction.commit()?;
        stored.revision = revision as u64;
        Ok(stored)
    }

    pub fn delete(
        &mut self,
        scope: &Scope,
        draft: DraftId,
        expected_revision: u64,
    ) -> Result<(), Error> {
        self.delete_checked(scope, draft, expected_revision, || true)
    }

    pub fn delete_checked(
        &mut self,
        scope: &Scope,
        draft: DraftId,
        expected_revision: u64,
        may_delete: impl FnOnce() -> bool,
    ) -> Result<(), Error> {
        let expected_revision =
            i64::try_from(expected_revision).map_err(|_| Error::RevisionConflict)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !may_delete() {
            return Err(Error::DeletionFenced);
        }
        let changes = transaction.execute(
            "DELETE FROM drafts
             WHERE origin = ? AND deployment_epoch = ? AND actor = ? AND draft_id = ?
               AND revision = ?",
            params![
                scope.origin(),
                scope.deployment_epoch().to_string(),
                scope.actor(),
                draft.as_uuid().to_string(),
                expected_revision,
            ],
        )?;
        if changes != 1 {
            return Err(Error::RevisionConflict);
        }
        transaction.commit()?;
        Ok(())
    }
}

fn decode(row: &Row<'_>) -> Result<StoredDraft, Error> {
    let id = DraftId::parse(row.get_ref(0)?.as_str().map_err(|_| Error::InvalidDraft)?)
        .ok_or(Error::InvalidDraft)?;
    let revision = u64::try_from(row.get::<_, i64>(1)?).map_err(|_| Error::InvalidDraft)?;
    let body = serde_json::from_str(row.get_ref(2)?.as_str().map_err(|_| Error::InvalidDraft)?)?;
    let draft = Draft { id, body };
    if !draft.is_valid() || revision == 0 {
        return Err(Error::InvalidDraft);
    }
    Ok(StoredDraft { draft, revision })
}

fn get(connection: &Connection, scope: &Scope, id: DraftId) -> Result<Option<StoredDraft>, Error> {
    let mut statement = connection.prepare(
        "SELECT draft_id, revision, body FROM drafts
         WHERE origin = ? AND deployment_epoch = ? AND actor = ? AND draft_id = ?",
    )?;
    let mut rows = statement.query(params![
        scope.origin(),
        scope.deployment_epoch().to_string(),
        scope.actor(),
        id.as_uuid().to_string()
    ])?;
    rows.next()?.map(decode).transpose()
}

fn same_durable_state(previous: Option<&DraftBody>, next: &DraftBody) -> bool {
    match (previous, next) {
        (Some(DraftBody::Sales(original)), DraftBody::Sales(edited)) => {
            original.same_durable_state(edited)
        }
        (None, DraftBody::Sales(edited)) => {
            edited.baseline().is_none()
                && edited.last_settled().is_none()
                && edited.line_bindings().is_empty()
        }
        (Some(_), DraftBody::Sales(_)) | (Some(DraftBody::Sales(_)), _) => false,
        (Some(DraftBody::Receipt(original)), DraftBody::Receipt(edited)) => {
            original.baseline() == edited.baseline()
                && original.last_settled() == edited.last_settled()
        }
        (Some(DraftBody::Receipt(_)), DraftBody::ReceiptSample(_)) => false,
        (_, DraftBody::Receipt(edited)) => {
            edited.baseline().is_none() && edited.last_settled().is_none()
        }
        (_, DraftBody::ReceiptSample(_)) => true,
    }
}

struct SalesOperation<'a> {
    record: &'a PendingWrite,
    origin: &'a str,
    epoch: String,
    actor: i32,
    draft_id: DraftId,
    draft_key: String,
    operation: String,
    kind: OperationKind,
}

impl<'a> SalesOperation<'a> {
    fn new(record: &'a PendingWrite) -> Result<Self, Error> {
        let kind = match record.journal_kind() {
            Some(
                kind @ (OperationKind::SalesCreate
                | OperationKind::SalesUpdate
                | OperationKind::SalesPost),
            ) => kind,
            _ => return Err(Error::InvalidSettlement),
        };
        let draft_id = record.draft_id().ok_or(Error::InvalidSettlement)?;
        let scope = record.scope();
        Ok(Self {
            record,
            origin: scope.origin(),
            epoch: scope.deployment_epoch().to_string(),
            actor: scope.actor(),
            draft_id,
            draft_key: draft_id.as_uuid().to_string(),
            operation: record.operation_id().to_string(),
            kind,
        })
    }

    fn captured(&self, connection: &Connection) -> Result<Option<String>, Error> {
        let row = connection.query_row(
            "SELECT line_identities FROM sales_dispatch WHERE origin = ? AND deployment_epoch = ? AND actor = ?
             AND draft_id = ? AND operation_id = ? AND operation_kind = ? AND target_id IS ? AND fingerprint = ?",
            params![self.origin, self.epoch, self.actor, self.draft_key, self.operation, self.kind.as_str(), self.record.target_id(), self.record.fingerprint()],
            |row| row.get(0),
        ).optional()?;
        Ok(row)
    }

    fn previous(
        &self,
        connection: &Connection,
        committed: bool,
    ) -> Result<Option<Option<SalesServerBaseline>>, Error> {
        let row = connection.query_row(
            "SELECT operation_kind, target_id, fingerprint, committed, baseline FROM sales_settlements
             WHERE origin = ? AND deployment_epoch = ? AND actor = ? AND draft_id = ? AND operation_id = ?",
            params![self.origin, self.epoch, self.actor, self.draft_key, self.operation],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?, row.get::<_, String>(2)?, row.get(3)?, row.get::<_, String>(4)?)),
        ).optional()?;
        let Some((kind, target, fingerprint, was_committed, baseline)) = row else {
            return Ok(None);
        };
        if (kind.as_str(), target, fingerprint.as_str(), was_committed)
            != (
                self.kind.as_str(),
                self.record.target_id(),
                self.record.fingerprint(),
                committed,
            )
        {
            return Err(Error::InvalidSettlement);
        }
        Ok(Some(serde_json::from_str(&baseline)?))
    }
}

fn matches_sales_target(draft: &SalesDraft, target: Option<i64>) -> bool {
    matches!((target, draft.baseline()), (None, None))
        || matches!((target, draft.baseline()), (Some(target), Some(SalesServerBaseline::Draft { sale_id, .. })) if target == *sale_id)
}

fn sales_settlement_shape(
    kind: OperationKind,
    target: Option<i64>,
    baseline: Option<&SalesServerBaseline>,
    committed: bool,
) -> bool {
    if baseline.is_some_and(|baseline| {
        !baseline.is_valid() || target.is_some_and(|id| baseline.sale_id() != id)
    }) {
        return false;
    }
    matches!(
        (kind, committed, baseline),
        (
            OperationKind::SalesCreate | OperationKind::SalesUpdate,
            true,
            Some(SalesServerBaseline::Draft { .. })
        ) | (
            OperationKind::SalesPost,
            true,
            Some(SalesServerBaseline::Posted { .. })
        ) | (OperationKind::SalesCreate, false, None)
            | (
                OperationKind::SalesUpdate | OperationKind::SalesPost,
                false,
                Some(_)
            )
    )
}

fn assigned_sales_lines(
    sales: &SalesDraft,
    captured: &[SalesLineBinding],
    lines: &[client_core::sales::SalesServerLine],
) -> Result<Vec<SalesLineBinding>, Error> {
    if captured.len() != lines.len() {
        return Err(Error::InvalidSettlement);
    }
    captured
        .iter()
        .zip(lines)
        .map(|(submitted, returned)| {
            let valid = if submitted.sale_line_id == 0 {
                !sales
                    .line_bindings()
                    .iter()
                    .any(|line| line.sale_line_id == returned.sale_line_id)
            } else {
                submitted.sale_line_id == returned.sale_line_id
                    && sales.server_line_id(submitted.line_id) == Some(returned.sale_line_id)
            };
            valid
                .then_some(SalesLineBinding {
                    line_id: submitted.line_id,
                    sale_line_id: returned.sale_line_id,
                })
                .ok_or(Error::InvalidSettlement)
        })
        .collect()
}

enum SettlementRetry {
    Unchanged,
    Refresh,
}

fn sales_settlement_retry(
    previous: Option<&SalesServerBaseline>,
    current: Option<&SalesServerBaseline>,
    committed: bool,
) -> Result<SettlementRetry, Error> {
    if previous == current {
        return Ok(SettlementRetry::Unchanged);
    }
    if let (
        Some(SalesServerBaseline::Posted {
            sale_id,
            version,
            posted_at_utc,
            detail,
        }),
        Some(SalesServerBaseline::Posted {
            sale_id: incoming_id,
            version: incoming_version,
            posted_at_utc: incoming_time,
            detail: incoming_detail,
        }),
    ) = (previous, current)
    {
        if (sale_id, version, posted_at_utc) != (incoming_id, incoming_version, incoming_time) {
            return Err(Error::InvalidSettlement);
        }
        return match (detail, incoming_detail) {
            (None, Some(_)) => Ok(SettlementRetry::Refresh),
            (Some(_), None) => Ok(SettlementRetry::Unchanged),
            _ => Err(Error::InvalidSettlement),
        };
    }
    if committed || matches!(previous, Some(SalesServerBaseline::Posted { .. })) {
        return Err(Error::InvalidSettlement);
    }
    Ok(SettlementRetry::Refresh)
}

fn settlement_shape(
    kind: OperationKind,
    target: Option<i64>,
    baseline: Option<&ReceiptServerBaseline>,
    committed: bool,
) -> bool {
    if baseline.is_some_and(|baseline| {
        !baseline.is_valid() || target.is_some_and(|id| baseline.receipt_id() != id)
    }) {
        return false;
    }
    matches!(
        (kind, committed, baseline),
        (
            OperationKind::ReceiptCreate | OperationKind::ReceiptUpdate,
            true,
            Some(ReceiptServerBaseline::Draft { .. })
        ) | (
            OperationKind::ReceiptPost,
            true,
            Some(ReceiptServerBaseline::Posted { .. })
        ) | (OperationKind::ReceiptCreate, false, None)
            | (
                OperationKind::ReceiptUpdate | OperationKind::ReceiptPost,
                false,
                Some(_)
            )
    )
}
