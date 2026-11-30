use std::{path::Path, time::Duration};

use client_core::{
    drafts::{Draft, DraftBody, DraftId, Scope, StoredDraft},
    receipt::{ReceiptServerBaseline, ReceiptSettlement},
    recovery::{OperationKind, PendingWrite, RecoveryProtocol},
};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

const VERSION: i64 = 2;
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
            1 => {}
            _ => return Err(Error::UnsupportedSchema(version)),
        }
        if version < VERSION {
            transaction.execute_batch(SETTLEMENT_SCHEMA)?;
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
