use api_client::{
    catalog::{
        CatalogLookup, CatalogMutationAck, CatalogPage, CatalogPermissions, Customer,
        CustomerMutation, CustomerSaveRequest, FrozenCustomerMutation, FrozenWarehouseMutation,
        Warehouse, WarehouseMutation, WarehouseSaveRequest, customers, warehouses,
    },
    transport::RequestFailure,
};
use client_core::{
    catalog::{CatalogField, CatalogInputError, ReferenceCatalog, ReferenceKey, ReferenceOption},
    customers::CustomerForm,
    products::{ProductPageQuery, ProductViewKey},
    warehouses::WarehouseForm,
    workspace::TabId,
};
use tokio::sync::oneshot;

use crate::{
    network_admission::{CatalogWriteAccess, FeatureNetwork},
    recovery::DispatchResult,
    recovery_ui::CurrentApi,
};

const LOOKUP_LIMIT: i32 = 50;

pub(super) trait Port {
    fn submit(&self, request: Request) -> bool;
}

pub(crate) struct CatalogServices<'a> {
    pub(super) view: ProductViewKey,
    pub(super) fence_clear: bool,
    pub(super) port: &'a dyn Port,
}

impl FeatureNetwork {
    pub(crate) fn catalog_services(&self, tab: TabId) -> CatalogServices<'_> {
        CatalogServices {
            view: ProductViewKey {
                workspace: self.workspace.clone(),
                tab,
                auth_generation: self.api.generation,
            },
            fence_clear: self.writes.as_ref().is_some_and(|access| access.open),
            port: self,
        }
    }
}

pub(super) enum Request {
    Permissions(
        ReferenceCatalog,
        oneshot::Sender<Result<CatalogPermissions, RequestFailure>>,
    ),
    Read(
        ReferenceCatalog,
        Query,
        oneshot::Sender<Result<Page, RequestFailure>>,
    ),
    Write(Mutation, oneshot::Sender<Written>),
}

pub(super) enum Query {
    Page(ProductPageQuery),
    Quick(String),
}

impl Port for FeatureNetwork {
    fn submit(&self, request: Request) -> bool {
        let CurrentApi {
            client,
            generation,
            scope,
        } = self.api.clone();
        let writes = self.writes.clone();
        let context = self.context.clone();
        self.spawn(async move {
            match request {
                Request::Permissions(kind, reply) => {
                    let result = match kind {
                        ReferenceCatalog::Warehouse => {
                            warehouses::permissions(&client, generation, &scope).await
                        }
                        ReferenceCatalog::Customer => {
                            customers::permissions(&client, generation, &scope).await
                        }
                    };
                    let _ = reply.send(result);
                }
                Request::Read(kind, query, reply) => {
                    let result = match (kind, query) {
                        (ReferenceCatalog::Warehouse, Query::Page(query)) => warehouses::list(
                            &client,
                            generation,
                            &scope,
                            search(&query.search),
                            query.page_number,
                            query.page_size,
                            query.include_inactive,
                        )
                        .await
                        .map(Page::from),
                        (ReferenceCatalog::Customer, Query::Page(query)) => customers::list(
                            &client,
                            generation,
                            &scope,
                            search(&query.search),
                            query.page_number,
                            query.page_size,
                            query.include_inactive,
                        )
                        .await
                        .map(Page::from),
                        (ReferenceCatalog::Warehouse, Query::Quick(text)) => warehouses::lookup(
                            &client,
                            generation,
                            &scope,
                            search(&text),
                            LOOKUP_LIMIT,
                        )
                        .await
                        .map(|items| Page::quick(ReferenceCatalog::Warehouse, items)),
                        (ReferenceCatalog::Customer, Query::Quick(text)) => customers::lookup(
                            &client,
                            generation,
                            &scope,
                            search(&text),
                            LOOKUP_LIMIT,
                        )
                        .await
                        .map(|items| Page::quick(ReferenceCatalog::Customer, items)),
                    };
                    let _ = reply.send(result);
                }
                Request::Write(mutation, reply) => {
                    let api = CurrentApi {
                        client,
                        generation,
                        scope,
                    };
                    let _ = reply.send(write(&api, writes.as_ref(), &context, mutation).await);
                }
            }
        })
    }
}

fn search(text: &str) -> Option<&str> {
    (!text.is_empty()).then_some(text)
}

pub(super) enum Mutation {
    Warehouse(WarehouseMutation),
    Customer(CustomerMutation),
}

impl Mutation {
    pub(super) fn active(key: ReferenceKey, is_active: bool) -> Self {
        match key.catalog() {
            ReferenceCatalog::Warehouse => Self::Warehouse(WarehouseMutation::SetActive {
                id: key.id(),
                is_active,
            }),
            ReferenceCatalog::Customer => Self::Customer(CustomerMutation::SetActive {
                id: key.id(),
                is_active,
            }),
        }
    }

    fn active_change(&self) -> Option<(ReferenceKey, bool)> {
        let (catalog, id, active) = match self {
            Self::Warehouse(WarehouseMutation::SetActive { id, is_active }) => {
                (ReferenceCatalog::Warehouse, *id, *is_active)
            }
            Self::Customer(CustomerMutation::SetActive { id, is_active }) => {
                (ReferenceCatalog::Customer, *id, *is_active)
            }
            _ => return None,
        };
        Some((key(catalog, id), active))
    }
}

pub(super) enum Written {
    Saved(Row),
    Active(ReferenceKey, bool),
    NotSent(Option<RequestFailure>),
    Unknown(Option<RequestFailure>),
    Fenced,
    Unavailable,
}

async fn write(
    api: &CurrentApi,
    writes: Option<&CatalogWriteAccess>,
    context: &egui::Context,
    mutation: Mutation,
) -> Written {
    let Some(writes) = writes.filter(|writes| writes.open) else {
        return Written::Fenced;
    };
    let active = mutation.active_change();
    match mutation {
        Mutation::Warehouse(mutation) => {
            let Ok((frozen, prepared)) = FrozenWarehouseMutation::new(api.scope.clone(), mutation)
            else {
                return Written::NotSent(None);
            };
            written(
                writes
                    .execute(context, prepared, async |permit| {
                        frozen
                            .dispatch(permit, &api.client, api.generation)
                            .await
                            .into()
                    })
                    .await,
                active,
            )
        }
        Mutation::Customer(mutation) => {
            let Ok((frozen, prepared)) = FrozenCustomerMutation::new(api.scope.clone(), mutation)
            else {
                return Written::NotSent(None);
            };
            written(
                writes
                    .execute(context, prepared, async |permit| {
                        frozen
                            .dispatch(permit, &api.client, api.generation)
                            .await
                            .into()
                    })
                    .await,
                active,
            )
        }
    }
}

fn written<T: Into<Row>>(
    result: DispatchResult<CatalogMutationAck<T>>,
    active: Option<(ReferenceKey, bool)>,
) -> Written {
    match result {
        DispatchResult::Acknowledged(CatalogMutationAck::Saved(item)) => {
            Written::Saved(item.into())
        }
        DispatchResult::Acknowledged(CatalogMutationAck::ActiveChanged) => match active {
            Some((id, active)) => Written::Active(id, active),
            None => Written::Unknown(None),
        },
        DispatchResult::NotSent(error) => Written::NotSent(error),
        DispatchResult::Uncertain { error, .. } => Written::Unknown(error),
        DispatchResult::Fenced => Written::Fenced,
        DispatchResult::Unavailable => Written::Unavailable,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Form {
    Warehouse(WarehouseForm),
    Customer(CustomerForm),
}

impl Form {
    pub(super) fn new(kind: ReferenceCatalog) -> Self {
        match kind {
            ReferenceCatalog::Warehouse => Self::Warehouse(WarehouseForm::default()),
            ReferenceCatalog::Customer => Self::Customer(CustomerForm::default()),
        }
    }

    pub(super) fn errors(&self) -> Vec<(CatalogField, CatalogInputError)> {
        match self {
            Self::Warehouse(form) => form.errors(),
            Self::Customer(form) => form.errors(),
        }
    }

    pub(super) fn save(&self, target: Option<ReferenceKey>) -> Mutation {
        match self {
            Self::Warehouse(form) => {
                let body = WarehouseSaveRequest {
                    code: form.code.clone(),
                    name: form.name.clone(),
                    address: form.address.clone(),
                };
                Mutation::Warehouse(match target {
                    Some(key) => WarehouseMutation::Update { id: key.id(), body },
                    None => WarehouseMutation::Create(body),
                })
            }
            Self::Customer(form) => {
                let body = CustomerSaveRequest {
                    code: form.code.clone(),
                    name: form.name.clone(),
                    address: form.address.clone(),
                    phone: form.phone.clone(),
                    tax_code: form.tax_code.clone(),
                };
                Mutation::Customer(match target {
                    Some(key) => CustomerMutation::Update { id: key.id(), body },
                    None => CustomerMutation::Create(body),
                })
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct Row {
    pub(super) entry: ReferenceOption,
    pub(super) active: bool,
    pub(super) form: Option<Form>,
}

impl From<Warehouse> for Row {
    fn from(item: Warehouse) -> Self {
        Self {
            entry: ReferenceOption {
                key: key(ReferenceCatalog::Warehouse, item.id.get()),
                code: item.code.clone(),
                name: item.name.clone(),
            },
            active: item.is_active,
            form: Some(Form::Warehouse(WarehouseForm {
                code: item.code,
                name: item.name,
                address: item.address,
            })),
        }
    }
}

impl From<Customer> for Row {
    fn from(item: Customer) -> Self {
        Self {
            entry: ReferenceOption {
                key: key(ReferenceCatalog::Customer, item.id.get()),
                code: item.code.clone(),
                name: item.name.clone(),
            },
            active: item.is_active,
            form: Some(Form::Customer(CustomerForm {
                code: item.code,
                name: item.name,
                address: item.address,
                phone: item.phone,
                tax_code: item.tax_code,
            })),
        }
    }
}

fn key(kind: ReferenceCatalog, id: i32) -> ReferenceKey {
    ReferenceKey::new(kind, id).expect("positive ID decoded from the catalog")
}

pub(super) struct Page {
    pub(super) rows: Vec<Row>,
    pub(super) number: i32,
    pub(super) size: i32,
    pub(super) total: i64,
}

impl<T: Into<Row>> From<CatalogPage<T>> for Page {
    fn from(page: CatalogPage<T>) -> Self {
        Self {
            rows: page.items.into_iter().map(Into::into).collect(),
            number: page.page_number,
            size: page.page_size,
            total: page.total_count,
        }
    }
}

impl Page {
    fn quick(kind: ReferenceCatalog, items: Vec<CatalogLookup>) -> Self {
        Self {
            number: 1,
            size: LOOKUP_LIMIT,
            total: items.len() as i64,
            rows: items
                .into_iter()
                .map(|item| Row {
                    entry: ReferenceOption {
                        key: key(kind, item.id.get()),
                        code: item.code,
                        name: item.name,
                    },
                    active: item.is_active,
                    form: None,
                })
                .collect(),
        }
    }
}
