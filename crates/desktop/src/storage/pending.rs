use std::{fs, io, path::Path, time::Duration};

use client_core::{
    drafts::{DraftId, Scope},
    recovery::{DispatchPermit, Fence, PendingWrite, PreparedWrite, ReleasePermit, StoredPending},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use tempfile::NamedTempFile;

const VERSION: i64 = 1;
const APPLICATION_ID: i64 = 0x4d44_504e; // MDPN
const SCHEMA: &str = "CREATE TABLE pending_write (
    slot INTEGER PRIMARY KEY CHECK (slot = 1),
    origin TEXT NOT NULL,
    deployment_epoch TEXT NOT NULL,
    actor INTEGER NOT NULL CHECK (actor BETWEEN 1 AND 2147483647),
    operation_id TEXT NOT NULL,
    protocol TEXT NOT NULL,
    kind TEXT NOT NULL,
    method TEXT NOT NULL,
    route_scope TEXT NOT NULL,
    target_id INTEGER CHECK (target_id > 0),
    fingerprint TEXT NOT NULL,
    draft_id TEXT,
    readback_code TEXT
) STRICT";

#[derive(Debug)]
pub enum PendingError {
    Io(io::Error),
    Sql(rusqlite::Error),
    InvalidDatabase,
    UnsupportedSchema(i64),
    InvalidRecord,
}

impl From<io::Error> for PendingError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for PendingError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sql(error)
    }
}

#[derive(Debug)]
pub enum Reservation {
    Reserved(DispatchPermit),
    Fenced,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReleaseResult {
    Released,
    Changed,
}

/// One durable write slot for this application-data directory across all server scopes.
pub struct PendingStore {
    connection: Connection,
}

impl PendingStore {
    pub fn open(path: &Path) -> Result<Self, PendingError> {
        if !path.try_exists()? {
            create_database(path)?;
        }
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure(&connection)?;
        validate_metadata(&connection)?;
        let integrity: String =
            connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if integrity != "ok" {
            return Err(PendingError::InvalidDatabase);
        }
        Ok(Self { connection })
    }

    pub fn inspect(&self, scope: Option<&Scope>) -> Result<Fence, PendingError> {
        let transaction = self.connection.unchecked_transaction()?;
        validate_metadata(&transaction)?;
        let result = match load(&transaction)? {
            Some(record) if scope == Some(record.scope()) => Fence::Owned(record),
            Some(_) => Fence::OtherOwner,
            None => Fence::Clear,
        };
        transaction.commit()?;
        Ok(result)
    }

    pub fn reserve(&mut self, prepared: PreparedWrite) -> Result<Reservation, PendingError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        validate_metadata(&transaction)?;
        if load(&transaction)?.is_some() {
            transaction.commit()?;
            return Ok(Reservation::Fenced);
        }
        let record = prepared.record();
        let protocol =
            serde_json::to_string(&record.protocol()).map_err(|_| PendingError::InvalidRecord)?;
        let kind =
            serde_json::to_string(&record.kind()).map_err(|_| PendingError::InvalidRecord)?;
        let scope = record.scope();
        let inserted = transaction.execute(
            "INSERT INTO pending_write (
                slot, origin, deployment_epoch, actor, operation_id, protocol, kind,
                method, route_scope, target_id, fingerprint, draft_id, readback_code
             ) VALUES (1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                scope.origin(),
                scope.deployment_epoch().to_string(),
                scope.actor(),
                record.operation_id().to_string(),
                protocol,
                kind,
                record.method(),
                record.route_scope(),
                record.target_id(),
                record.fingerprint(),
                record.draft_id().map(|id| id.as_uuid().to_string()),
                record.readback_code(),
            ],
        )?;
        if inserted != 1 || load(&transaction)?.as_ref() != Some(record) {
            return Err(PendingError::InvalidRecord);
        }
        transaction.commit()?;
        Ok(Reservation::Reserved(prepared.admit()))
    }

    pub fn release(&mut self, permit: &ReleasePermit) -> Result<ReleaseResult, PendingError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        validate_metadata(&transaction)?;
        if load(&transaction)?.as_ref() != Some(permit.record()) {
            transaction.commit()?;
            return Ok(ReleaseResult::Changed);
        }
        let deleted = transaction.execute("DELETE FROM pending_write WHERE slot = 1", [])?;
        if deleted != 1 || load(&transaction)?.is_some() {
            return Err(PendingError::InvalidRecord);
        }
        transaction.commit()?;
        Ok(ReleaseResult::Released)
    }
}

fn configure(connection: &Connection) -> Result<(), PendingError> {
    connection.busy_timeout(Duration::from_secs(2))?;
    connection.pragma_update(None, "synchronous", "FULL")?;
    Ok(())
}

fn create_database(path: &Path) -> Result<(), PendingError> {
    let directory = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory)?;
    let staging = NamedTempFile::new_in(directory)?;
    {
        let mut connection = Connection::open(staging.path())?;
        configure(&connection)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(SCHEMA, [])?;
        transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
        transaction.pragma_update(None, "user_version", VERSION)?;
        transaction.commit()?;
        connection.close().map_err(|(_, error)| error)?;
    }
    // Publish only a complete database. A second first-run process can win publication.
    staging.as_file().sync_all()?;
    match staging.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error.into()),
    }
}

fn validate_metadata(connection: &Connection) -> Result<(), PendingError> {
    let application: i64 =
        connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if application != APPLICATION_ID {
        return Err(PendingError::InvalidDatabase);
    }
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != VERSION {
        return Err(PendingError::UnsupportedSchema(version));
    }
    let schema: Option<String> = connection
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'pending_write'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if schema.as_deref() != Some(SCHEMA) {
        return Err(PendingError::InvalidDatabase);
    }
    Ok(())
}

fn load(connection: &Connection) -> Result<Option<PendingWrite>, PendingError> {
    let mut statement = connection.prepare(
        "SELECT slot, origin, deployment_epoch, actor, operation_id, protocol, kind,
                method, route_scope, target_id, fingerprint, draft_id, readback_code
         FROM pending_write",
    )?;
    let mut rows = statement.query([])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    if row.get::<_, i64>(0)? != 1 {
        return Err(PendingError::InvalidRecord);
    }
    let text = |index| -> Result<&str, PendingError> {
        row.get_ref(index)?
            .as_str()
            .map_err(|_| PendingError::InvalidRecord)
    };
    let scope = Scope::from_verified_context(text(1)?, text(2)?, row.get(3)?)
        .ok_or(PendingError::InvalidRecord)?;
    let draft_id: Option<String> = row.get(11)?;
    let draft_id = draft_id
        .as_deref()
        .map(|id| DraftId::parse(id).ok_or(PendingError::InvalidRecord))
        .transpose()?;
    let record = PendingWrite::restore(StoredPending {
        scope,
        operation_id: text(4)?,
        protocol: serde_json::from_str(text(5)?).map_err(|_| PendingError::InvalidRecord)?,
        kind: serde_json::from_str(text(6)?).map_err(|_| PendingError::InvalidRecord)?,
        method: text(7)?,
        route_scope: text(8)?,
        target_id: row.get(9)?,
        fingerprint: row.get(10)?,
        draft_id,
        readback_code: row.get(12)?,
    })
    .map_err(|_| PendingError::InvalidRecord)?;
    if rows.next()?.is_some() {
        return Err(PendingError::InvalidRecord);
    }
    Ok(Some(record))
}
