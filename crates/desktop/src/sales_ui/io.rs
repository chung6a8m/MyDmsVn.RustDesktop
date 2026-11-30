use api_client::{
    dto::{SalesDetail, SalesList},
    products, receipt,
    sales::{self, SalesCapabilities, SalesListQuery},
    transport::RequestFailure,
};
use client_core::{
    drafts::StoredDraft, products::ProductViewKey, receipt::ReceiptReference, workspace::TabId,
};
use tokio::sync::{mpsc, oneshot};

use crate::{
    catalog_ui::CatalogServices,
    document_ui::{DocumentUpdate, DocumentWiring, LocalDocumentUpdate},
    network_admission::FeatureNetwork,
    print_ui::PrintRequest,
    printing_runtime,
    sales_workflow::{SalesAction, SalesResult, SalesWorkflow},
};

use api_client::dto::SalesCursor;
const LOOKUP_LIMIT: i32 = 50;

pub(crate) type SalesWiring = DocumentWiring<SalesWorkflow>;

pub(super) trait Port {
    fn submit(&self, request: Request) -> bool;
}

pub(crate) struct SalesServices<'a> {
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
    Permissions(oneshot::Sender<Result<SalesCapabilities, RequestFailure>>),
    References(
        References,
        String,
        oneshot::Sender<Result<Vec<ReceiptReference>, RequestFailure>>,
    ),
    History(
        Option<SalesCursor>,
        oneshot::Sender<Result<SalesList, RequestFailure>>,
    ),
    Detail(i64, oneshot::Sender<Result<SalesDetail, RequestFailure>>),
    Write(Box<StoredDraft>, SalesAction, oneshot::Sender<SalesResult>),
    Reload(Box<StoredDraft>, oneshot::Sender<bool>),
    Adopt(Box<StoredDraft>, oneshot::Sender<bool>),
}

pub(crate) struct SalesExecutor<'a> {
    pub(crate) network: &'a FeatureNetwork,
    pub(crate) wiring: &'a SalesWiring,
    pub(crate) tab: TabId,
}

impl SalesExecutor<'_> {
    fn view(&self) -> ProductViewKey {
        ProductViewKey {
            workspace: self.network.workspace.clone(),
            tab: self.tab,
            auth_generation: self.network.api.generation,
        }
    }

    pub(crate) fn services(&self) -> SalesServices<'_> {
        SalesServices {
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

impl Port for SalesExecutor<'_> {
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
                        .send(sales::capabilities(&api.client, api.generation, &api.scope).await);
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
                Request::History(cursor, reply) => {
                    let query = SalesListQuery {
                        cursor: cursor.as_ref(),
                        ..SalesListQuery::default()
                    };
                    let _ = reply
                        .send(sales::list(&api.client, api.generation, &api.scope, query).await);
                }
                Request::Detail(id, reply) => {
                    let _ =
                        reply.send(sales::get(&api.client, api.generation, &api.scope, id).await);
                }
                Request::Write(stored, action, reply) => {
                    let mut result = if let Some(writes) = &writes {
                        writes
                            .submit_sales(&context, &workflow, &api, *stored, action)
                            .await
                    } else {
                        SalesResult::Fenced
                    };
                    if let SalesResult::Saved(stored) = &result {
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
                            result = SalesResult::Unavailable;
                        }
                    }
                    let _ = reply.send(result);
                }
                Request::Reload(expected, result) => {
                    let fresh = workflow.read_local(api.scope, expected.draft.id).await;
                    queue_reload(&updates, view, expected, fresh, result).await;
                }
                Request::Adopt(expected, result) => {
                    let fresh = workflow
                        .adopt_reviewed_draft(
                            &api.client,
                            api.generation,
                            &api.scope,
                            (*expected).clone(),
                        )
                        .await;
                    queue_reload(&updates, view, expected, fresh, result).await;
                }
            }
        })
    }
}

async fn queue_reload(
    updates: &mpsc::Sender<DocumentUpdate>,
    view: ProductViewKey,
    expected: Box<StoredDraft>,
    fresh: Option<StoredDraft>,
    result: oneshot::Sender<bool>,
) {
    if let Some(fresh) = fresh {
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

fn reference(id: i32, code: String, name: String) -> ReceiptReference {
    ReceiptReference {
        id,
        label: format!("{name} · {code}"),
    }
}
