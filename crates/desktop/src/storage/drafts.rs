use std::{path::Path, time::Duration};

use client_core::drafts::{Draft, DraftId, Scope, StoredDraft};
use rusqlite::{Connection, TransactionBehavior, params};

const VERSION: i64 = 1;

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Payload(serde_json::Error),
    UnsupportedSchema(i64),
    InvalidDraft,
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
                transaction.pragma_update(None, "user_version", VERSION)?;
            }
            _ => return Err(Error::UnsupportedSchema(version)),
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
            let id = DraftId::parse(row.get_ref(0)?.as_str().map_err(|_| Error::InvalidDraft)?)
                .ok_or(Error::InvalidDraft)?;
            let revision = u64::try_from(row.get::<_, i64>(1)?).map_err(|_| Error::InvalidDraft)?;
            let body =
                serde_json::from_str(row.get_ref(2)?.as_str().map_err(|_| Error::InvalidDraft)?)?;
            let draft = Draft { id, body };
            if !draft.is_valid() || revision == 0 {
                return Err(Error::InvalidDraft);
            }
            drafts.push(StoredDraft { draft, revision });
        }
        Ok(drafts)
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

    pub fn delete(
        &mut self,
        scope: &Scope,
        draft: DraftId,
        expected_revision: u64,
    ) -> Result<(), Error> {
        let expected_revision =
            i64::try_from(expected_revision).map_err(|_| Error::RevisionConflict)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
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
