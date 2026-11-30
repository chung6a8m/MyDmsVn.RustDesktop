use std::path::PathBuf;

use api_client::{
    auth::{OperationProfile, Phase, SessionClient},
    transport::RequestFailure,
};
use client_core::{
    drafts::{DraftId, Scope, StoredDraft},
    recovery::{PendingWrite, RecoveryProtocol, ReleasePermit},
};

use crate::{
    recovery::{DispatchResult, WriteGate},
    storage::{
        drafts::{DraftStore, Error},
        pending::ReleaseResult,
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentAction {
    SaveServer,
    Post,
}

pub enum DocumentResult {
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

/// Constructed only after the linked draft transaction has committed.
pub struct DraftSettlement(Box<PendingWrite>);

impl DraftSettlement {
    pub(crate) fn matches(&self, record: &PendingWrite) -> bool {
        self.0.as_ref() == record
    }
}

#[derive(Clone, Copy)]
pub(crate) struct DocumentSession<'a> {
    pub(crate) client: &'a SessionClient,
    pub(crate) generation: u64,
    pub(crate) scope: &'a Scope,
}

impl DocumentSession<'_> {
    pub(crate) fn is_current(self) -> bool {
        let view = self.client.view();
        view.generation == self.generation
            && view.scope.as_ref() == Some(self.scope)
            && view.phase == Phase::Active
    }

    pub(crate) fn protocol(self) -> Option<RecoveryProtocol> {
        if !self.is_current() {
            return None;
        }
        match self.client.profile() {
            OperationProfile::Web4 => Some(RecoveryProtocol::Web4),
            OperationProfile::Web5 => Some(RecoveryProtocol::Web5),
            OperationProfile::LegacyWeb11 => None,
        }
    }

    pub(crate) fn result(self, result: DispatchResult<StoredDraft>) -> DocumentResult {
        match result {
            DispatchResult::Acknowledged(settled) if self.is_current() => {
                DocumentResult::Saved(settled)
            }
            DispatchResult::Acknowledged(_) => DocumentResult::Unavailable,
            DispatchResult::NotSent(error) => DocumentResult::NotSent(error),
            DispatchResult::Uncertain { record, error } => {
                DocumentResult::Uncertain { record, error }
            }
            DispatchResult::Fenced => DocumentResult::Fenced,
            DispatchResult::Unavailable => DocumentResult::Unavailable,
        }
    }
}

#[derive(Clone)]
pub(crate) struct LocalDocuments(pub(crate) PathBuf);

impl LocalDocuments {
    pub(crate) async fn read(&self, scope: Scope, id: DraftId) -> Option<StoredDraft> {
        self.call(move |store| store.get(&scope, id))
            .await
            .flatten()
    }

    pub(crate) async fn call<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut DraftStore) -> Result<T, Error> + Send + 'static,
    ) -> Option<T> {
        let path = self.0.clone();
        tokio::task::spawn_blocking(move || {
            DraftStore::open(&path).and_then(|mut store| work(&mut store))
        })
        .await
        .ok()?
        .ok()
    }

    pub(crate) async fn settle(
        &self,
        record: &PendingWrite,
        apply: impl FnOnce(&mut DraftStore, &PendingWrite) -> Result<StoredDraft, Error>
        + Send
        + 'static,
    ) -> Option<(StoredDraft, DraftSettlement)> {
        let record = Box::new(record.clone());
        self.call(move |store| {
            let stored = apply(store, &record)?;
            Ok((stored, DraftSettlement(record)))
        })
        .await
    }

    pub(crate) async fn release(
        &self,
        gate: &WriteGate,
        session: DocumentSession<'_>,
        permit: ReleasePermit,
        apply: impl FnOnce(&mut DraftStore, &PendingWrite) -> Result<StoredDraft, Error>
        + Send
        + 'static,
    ) -> Option<StoredDraft> {
        if session.scope != permit.record().scope() || !session.is_current() {
            return None;
        }
        let (stored, proof) = self.settle(permit.record(), apply).await?;
        if !session.is_current() {
            return None;
        }
        let released = gate.release_settled(permit, proof).await.ok()?;
        (matches!(released, ReleaseResult::Released) && session.is_current()).then_some(stored)
    }
}
