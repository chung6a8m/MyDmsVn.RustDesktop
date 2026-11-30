use api_client::{
    dto::{ReceiptDetail, Web3Page},
    products,
    receipt::{self, ReceiptCapabilities, ReceiptListQuery},
    transport::RequestFailure,
};
use client_core::{
    drafts::StoredDraft, products::ProductViewKey, receipt::ReceiptReference, workspace::TabId,
};
use tokio::sync::oneshot;

use crate::{
    catalog_ui::CatalogServices,
    document_ui::{DocumentUpdate, DocumentWiring, LocalDocumentUpdate},
    network_admission::FeatureNetwork,
    print_ui::PrintRequest,
    printing_runtime,
    receipt_workflow::{ReceiptAction, ReceiptResult, ReceiptWorkflow},
};

pub(crate) const HISTORY_PAGE_SIZE: i32 = 20;
const LOOKUP_LIMIT: i32 = 50;

pub(crate) type ReceiptWiring = DocumentWiring<ReceiptWorkflow>;

pub(super) trait Port {
    fn submit(&self, request: Request) -> bool;
}

pub(crate) struct ReceiptServices<'a> {
    pub(super) view: ProductViewKey,
    pub(super) fence_clear: bool,
    pub(super) catalog: Option<CatalogServices<'a>>,
    pub(super) port: &'a dyn Port,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum References {
    Employee,
    Product,
}

pub(super) enum Request {
    Print(PrintRequest),
    Permissions(oneshot::Sender<Result<ReceiptCapabilities, RequestFailure>>),
    References(
        References,
        String,
        oneshot::Sender<Result<Vec<ReceiptReference>, RequestFailure>>,
    ),
    History(
        i32,
        oneshot::Sender<Result<Web3Page<ReceiptDetail>, RequestFailure>>,
    ),
    Detail(i64, oneshot::Sender<Result<ReceiptDetail, RequestFailure>>),
    Write(
        Box<StoredDraft>,
        ReceiptAction,
        oneshot::Sender<ReceiptResult>,
    ),
    Reload(Box<StoredDraft>, oneshot::Sender<bool>),
}

pub(crate) struct ReceiptExecutor<'a> {
    pub(crate) network: &'a FeatureNetwork,
    pub(crate) wiring: &'a ReceiptWiring,
    pub(crate) tab: TabId,
}

impl ReceiptExecutor<'_> {
    fn view(&self) -> ProductViewKey {
        ProductViewKey {
            workspace: self.network.workspace.clone(),
            tab: self.tab,
            auth_generation: self.network.api.generation,
        }
    }

    pub(crate) fn services(&self) -> ReceiptServices<'_> {
        ReceiptServices {
            view: self.view(),
            fence_clear: self
                .network
                .writes
                .as_ref()
                .is_some_and(|writes| writes.open),
            catalog: Some(self.network.catalog_services(self.tab)),
            port: self,
        }
    }
}

impl Port for ReceiptExecutor<'_> {
    fn submit(&self, request: Request) -> bool {
        let api = self.network.api.clone();
        let view = self.view();
        let writes = self.network.writes.clone();
        let context = self.network.context.clone();
        let workflow = self.wiring.workflow.clone();
        let updates = self.wiring.updates.clone();
        self.network.spawn(async move {
            match request {
                Request::Print(PrintRequest::Printers(reply)) => {
                    let _ = reply.send(printing_runtime::printers().await);
                }
                Request::Print(PrintRequest::Spool(document, printer, reply)) => {
                    let result = printing_runtime::print_authorized(
                        &api.client,
                        api.generation,
                        &api.scope,
                        *document,
                        printer,
                    )
                    .await;
                    let _ = reply.send(result);
                }
                Request::Permissions(reply) => {
                    let _ = reply
                        .send(receipt::capabilities(&api.client, api.generation, &api.scope).await);
                }
                Request::References(kind, search, reply) => {
                    let search = (!search.is_empty()).then_some(search.as_str());
                    let result = match kind {
                        References::Employee => receipt::lookup_employees(
                            &api.client,
                            api.generation,
                            &api.scope,
                            search,
                            LOOKUP_LIMIT,
                        )
                        .await
                        .map(|items| {
                            items
                                .into_iter()
                                .filter(|item| item.is_active)
                                .map(|item| reference(item.id.get(), item.code, item.name))
                                .collect()
                        }),
                        References::Product => products::lookup(
                            &api.client,
                            api.generation,
                            &api.scope,
                            search,
                            LOOKUP_LIMIT,
                        )
                        .await
                        .map(|items| {
                            items
                                .into_iter()
                                .filter(|item| item.is_active)
                                .map(|item| reference(item.id.get(), item.code, item.name))
                                .collect()
                        }),
                    };
                    let _ = reply.send(result);
                }
                Request::History(page_number, reply) => {
                    let query = ReceiptListQuery {
                        page_number,
                        page_size: HISTORY_PAGE_SIZE,
                        warehouse_id: None,
                        status: None,
                        search: None,
                    };
                    let _ = reply
                        .send(receipt::list(&api.client, api.generation, &api.scope, query).await);
                }
                Request::Detail(id, reply) => {
                    let _ =
                        reply.send(receipt::get(&api.client, api.generation, &api.scope, id).await);
                }
                Request::Write(stored, action, reply) => {
                    let mut result = if let Some(writes) = &writes {
                        writes
                            .submit_receipt(&context, &workflow, &api, *stored, action)
                            .await
                    } else {
                        ReceiptResult::Fenced
                    };
                    if let ReceiptResult::Saved(stored) = &result {
                        let (applied, delivered) = oneshot::channel();
                        let queued = updates
                            .send(DocumentUpdate {
                                view,
                                outcome: LocalDocumentUpdate::Settled {
                                    stored: stored.clone(),
                                    applied,
                                },
                            })
                            .await
                            .is_ok();
                        context.request_repaint();
                        if !queued || delivered.await != Ok(true) {
                            result = ReceiptResult::Unavailable;
                        }
                    }
                    let _ = reply.send(result);
                }
                Request::Reload(expected, result) => {
                    if let Some(fresh) = workflow.read_local(api.scope, expected.draft.id).await {
                        let _ = updates
                            .send(DocumentUpdate {
                                view,
                                outcome: LocalDocumentUpdate::Reload {
                                    expected,
                                    fresh,
                                    result,
                                },
                            })
                            .await;
                    } else {
                        let _ = result.send(false);
                    }
                }
            }
        })
    }
}

fn reference(id: i32, code: String, name: String) -> ReceiptReference {
    ReceiptReference {
        id,
        label: format!("{name} · {code}"),
    }
}
