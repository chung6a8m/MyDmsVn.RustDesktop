use std::{path::PathBuf, sync::Arc};

use api_client::transport::{Delivery, RequestFailure};
use client_core::{
    drafts::Scope,
    recovery::{DispatchPermit, Fence, PendingWrite, PreparedWrite, ReleasePermit},
};

use crate::{
    document_workflow::DraftSettlement,
    storage::pending::{PendingStore, ReleaseResult, Reservation},
};

#[derive(Clone)]
pub struct WriteGate {
    path: PathBuf,
    on_reserved: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Debug)]
pub struct StoreUnavailable;

pub enum Attempt<T> {
    Acknowledged(T),
    DraftAcknowledged(T, DraftSettlement),
    NotSent(Option<RequestFailure>),
    Uncertain(Option<RequestFailure>),
}

impl<T> From<Result<T, RequestFailure>> for Attempt<T> {
    fn from(result: Result<T, RequestFailure>) -> Self {
        match result {
            Ok(result) => Self::Acknowledged(result),
            Err(error) if error.delivery == Delivery::NotSent => Self::NotSent(Some(error)),
            Err(error) => Self::Uncertain(Some(error)),
        }
    }
}

pub enum DispatchResult<T> {
    Acknowledged(T),
    NotSent(Option<RequestFailure>),
    Uncertain {
        record: Box<PendingWrite>,
        error: Option<RequestFailure>,
    },
    Fenced,
    Unavailable,
}

impl WriteGate {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            on_reserved: None,
        }
    }

    pub(crate) fn with_reservation_notice(
        &self,
        handler: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            path: self.path.clone(),
            on_reserved: Some(Arc::new(handler)),
        }
    }

    pub async fn inspect(&self, scope: Option<Scope>) -> Result<Fence, StoreUnavailable> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            PendingStore::open(&path)
                .and_then(|store| store.inspect(scope.as_ref()))
                .map_err(|_| StoreUnavailable)
        })
        .await
        .map_err(|_| StoreUnavailable)?
    }

    pub async fn release(
        &self,
        evidence: ReleasePermit,
    ) -> Result<ReleaseResult, StoreUnavailable> {
        if evidence.record().draft_id().is_some() {
            return Err(StoreUnavailable);
        }
        self.release_pending(evidence).await
    }

    pub(crate) async fn release_settled(
        &self,
        evidence: ReleasePermit,
        settlement: DraftSettlement,
    ) -> Result<ReleaseResult, StoreUnavailable> {
        if !settlement.matches(evidence.record()) {
            return Err(StoreUnavailable);
        }
        self.release_pending(evidence).await
    }

    async fn release_pending(
        &self,
        evidence: ReleasePermit,
    ) -> Result<ReleaseResult, StoreUnavailable> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            PendingStore::open(&path)
                .and_then(|mut store| store.release(&evidence))
                .map_err(|_| StoreUnavailable)
        })
        .await
        .map_err(|_| StoreUnavailable)?
    }

    /// The network callback starts after the durable reservation commits. It
    /// receives a single-use witness for the operation, with no retry path.
    pub async fn execute<T>(
        &self,
        intent: PreparedWrite,
        send: impl AsyncFnOnce(&DispatchPermit) -> Attempt<T>,
    ) -> DispatchResult<T> {
        let path = self.path.clone();
        let permit = match tokio::task::spawn_blocking(move || {
            PendingStore::open(&path).and_then(|mut store| store.reserve(intent))
        })
        .await
        {
            Ok(Ok(Reservation::Reserved(permit))) => permit,
            Ok(Ok(Reservation::Fenced)) => return DispatchResult::Fenced,
            _ => return DispatchResult::Unavailable,
        };
        if let Some(notice) = &self.on_reserved {
            notice();
        }
        let record = Box::new(permit.record().clone());
        let (result, settlement) = match send(&permit).await {
            Attempt::Acknowledged(result) => (result, None),
            Attempt::DraftAcknowledged(result, settlement) => (result, Some(settlement)),
            Attempt::NotSent(error) => {
                if matches!(
                    self.release_pending(permit.not_sent()).await,
                    Ok(ReleaseResult::Released)
                ) {
                    return DispatchResult::NotSent(error);
                }
                return DispatchResult::Uncertain { record, error };
            }
            Attempt::Uncertain(error) => return DispatchResult::Uncertain { record, error },
        };
        if let Some(evidence) = permit.acknowledged(record.scope()) {
            let released = match settlement {
                Some(settlement) => self.release_settled(evidence, settlement).await,
                None => self.release(evidence).await,
            };
            if matches!(released, Ok(ReleaseResult::Released)) {
                return DispatchResult::Acknowledged(result);
            }
        }
        DispatchResult::Uncertain {
            record,
            error: None,
        }
    }
}
