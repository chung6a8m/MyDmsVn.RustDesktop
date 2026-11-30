use std::path::PathBuf;

use api_client::transport::{Delivery, RequestFailure};
use client_core::{
    drafts::Scope,
    recovery::{DispatchPermit, Fence, PendingWrite, PreparedWrite, ReleasePermit},
};

use crate::storage::pending::{PendingStore, ReleaseResult, Reservation};

#[derive(Clone)]
pub struct WriteGate {
    path: PathBuf,
}

#[derive(Debug)]
pub struct StoreUnavailable;

pub enum Attempt<T> {
    Acknowledged(T),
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
        Self { path }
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
        let record = Box::new(permit.record().clone());
        match send(&permit).await {
            Attempt::Acknowledged(result) => {
                if record.draft_id().is_none()
                    && let Some(evidence) = permit.acknowledged(record.scope())
                    && matches!(self.release(evidence).await, Ok(ReleaseResult::Released))
                {
                    return DispatchResult::Acknowledged(result);
                }
                DispatchResult::Uncertain {
                    record,
                    error: None,
                }
            }
            Attempt::NotSent(error) => {
                if matches!(
                    self.release(permit.not_sent()).await,
                    Ok(ReleaseResult::Released)
                ) {
                    return DispatchResult::NotSent(error);
                }
                DispatchResult::Uncertain { record, error }
            }
            Attempt::Uncertain(error) => DispatchResult::Uncertain { record, error },
        }
    }
}
