use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use client_core::{
    drafts::StoredDraft,
    recovery::{DispatchPermit, PreparedWrite},
    workspace::Context as WorkspaceContext,
};

use tokio::{
    runtime::Handle,
    sync::{OwnedSemaphorePermit, Semaphore, oneshot},
};

use crate::{
    receipt_workflow::{ReceiptAction, ReceiptResult, ReceiptWorkflow},
    recovery::{Attempt, DispatchResult, WriteGate},
    recovery_ui::CurrentApi,
    sales_workflow::{SalesAction, SalesResult, SalesWorkflow},
};

const CAPACITY: usize = 8;

/// Shared admission for network jobs owned by document tabs.
#[derive(Clone)]
pub(crate) struct NetworkAdmission(Arc<Semaphore>);

impl Default for NetworkAdmission {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(CAPACITY)))
    }
}

impl NetworkAdmission {
    pub(crate) fn try_admit(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.0).try_acquire_owned().ok()
    }
}

pub(crate) const MAX_TAB_READS: usize = 2;

pub(crate) struct FeatureNetwork {
    pub(crate) workspace: WorkspaceContext,
    pub(crate) api: CurrentApi,
    pub(crate) writes: Option<CatalogWriteAccess>,
    pub(crate) runtime: Handle,
    pub(crate) context: egui::Context,
    pub(crate) admission: NetworkAdmission,
}

impl FeatureNetwork {
    pub(crate) fn spawn(&self, action: impl Future<Output = ()> + Send + 'static) -> bool {
        let Some(slot) = self.admission.try_admit() else {
            return false;
        };
        let context = self.context.clone();
        self.runtime.spawn(async move {
            action.await;
            drop(slot);
            context.request_repaint();
        });
        true
    }
}

#[derive(Clone)]
pub(crate) struct CatalogWriteAccess {
    pub(crate) gate: WriteGate,
    pub(crate) revision: Arc<AtomicU64>,
    pub(crate) open: bool,
}

impl CatalogWriteAccess {
    fn changed(&self, context: &egui::Context) {
        self.revision.fetch_add(1, Ordering::AcqRel);
        context.request_repaint();
    }

    fn document_gate(&self, context: &egui::Context) -> WriteGate {
        let notice = self.clone();
        let context = context.clone();
        self.gate
            .with_reservation_notice(move || notice.changed(&context))
    }

    pub(crate) async fn execute<T>(
        &self,
        context: &egui::Context,
        prepared: PreparedWrite,
        send: impl AsyncFnOnce(&DispatchPermit) -> Attempt<T>,
    ) -> DispatchResult<T> {
        if !self.open {
            return DispatchResult::Fenced;
        }
        let result = self
            .gate
            .execute(prepared, async |permit| {
                self.changed(context);
                send(permit).await
            })
            .await;
        self.changed(context);
        result
    }

    pub(crate) async fn submit_receipt(
        &self,
        context: &egui::Context,
        workflow: &ReceiptWorkflow,
        api: &CurrentApi,
        stored: StoredDraft,
        action: ReceiptAction,
    ) -> ReceiptResult {
        if !self.open {
            return ReceiptResult::Fenced;
        }
        let gate = self.document_gate(context);
        let result = workflow
            .submit(
                &gate,
                &api.client,
                api.generation,
                &api.scope,
                stored,
                action,
            )
            .await;
        self.changed(context);
        result
    }

    pub(crate) async fn submit_sales(
        &self,
        context: &egui::Context,
        workflow: &SalesWorkflow,
        api: &CurrentApi,
        stored: StoredDraft,
        action: SalesAction,
    ) -> SalesResult {
        if !self.open {
            return SalesResult::Fenced;
        }
        let gate = self.document_gate(context);
        let result = workflow
            .submit(
                &gate,
                &api.client,
                api.generation,
                &api.scope,
                stored,
                action,
            )
            .await;
        self.changed(context);
        result
    }
}

pub(crate) fn poll_reply<T>(receiver: &mut Option<oneshot::Receiver<T>>) -> Option<Option<T>> {
    let result = match receiver.as_mut()?.try_recv() {
        Ok(result) => Some(result),
        Err(oneshot::error::TryRecvError::Empty) => return None,
        Err(oneshot::error::TryRecvError::Closed) => None,
    };
    *receiver = None;
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_the_bound_and_releasing_a_job_restores_admission() {
        let admission = NetworkAdmission::default();
        let other_tab = admission.clone();
        let mut jobs: Vec<_> = (0..CAPACITY)
            .map(|_| admission.try_admit().unwrap())
            .collect();
        assert!(other_tab.try_admit().is_none());
        drop(jobs.pop());
        assert!(other_tab.try_admit().is_some());
    }
}
