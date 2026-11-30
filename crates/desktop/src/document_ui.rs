use client_core::{drafts::StoredDraft, products::ProductViewKey};
use tokio::sync::{mpsc, oneshot};

pub(crate) struct DocumentWiring<Workflow> {
    pub(crate) workflow: Workflow,
    pub(crate) updates: mpsc::Sender<DocumentUpdate>,
    pub(crate) received: mpsc::Receiver<DocumentUpdate>,
}

impl<Workflow> DocumentWiring<Workflow> {
    pub(crate) fn new(workflow: Workflow) -> Self {
        let (updates, received) = mpsc::channel(8);
        Self {
            workflow,
            updates,
            received,
        }
    }
}

pub(crate) struct DocumentUpdate {
    pub(crate) view: ProductViewKey,
    pub(crate) outcome: LocalDocumentUpdate,
}

pub(crate) enum LocalDocumentUpdate {
    Settled {
        stored: StoredDraft,
        applied: oneshot::Sender<bool>,
    },
    Reload {
        expected: Box<StoredDraft>,
        fresh: StoredDraft,
        result: oneshot::Sender<bool>,
    },
}
