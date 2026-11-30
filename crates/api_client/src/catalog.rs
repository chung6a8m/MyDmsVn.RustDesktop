//! Warehouse and Customer contracts and the common numbered Catalog reads.

use client_core::{
    drafts::Scope,
    recovery::{Catalog, DispatchPermit, PreparedWrite, ReadbackKind},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::form_urlencoded;

use crate::{
    auth::{ClientError, ProtectedRequest, SessionClient},
    dto::{PositiveInt32, Product, decode_success, objects},
    readback::FrozenReadback,
    transport::{Delivery, RequestFailure},
};

pub use crate::{
    readback::FreezeError,
    transport::{CatalogFieldError, CatalogFieldErrors},
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    bound(deserialize = "T: Deserialize<'de>")
)]
pub struct CatalogPage<T> {
    #[serde(deserialize_with = "objects")]
    pub items: Vec<T>,
    pub page_number: i32,
    pub page_size: i32,
    pub total_count: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CatalogLookup {
    pub id: PositiveInt32,
    pub code: String,
    pub name: String,
    pub is_active: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CatalogPermissions {
    pub read: bool,
    pub write: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Warehouse {
    pub id: PositiveInt32,
    pub code: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub is_active: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Customer {
    pub id: PositiveInt32,
    pub code: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tax_code: Option<String>,
    pub is_active: bool,
}

pub type WarehousePage = CatalogPage<Warehouse>;
pub type CustomerPage = CatalogPage<Customer>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WarehouseSaveRequest {
    pub code: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CustomerSaveRequest {
    pub code: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tax_code: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CatalogMutation<S> {
    Create(S),
    Update { id: i32, body: S },
    SetActive { id: i32, is_active: bool },
}

pub type WarehouseMutation = CatalogMutation<WarehouseSaveRequest>;
pub type CustomerMutation = CatalogMutation<CustomerSaveRequest>;

#[derive(Debug, Eq, PartialEq)]
pub enum CatalogMutationAck<T> {
    Saved(T),
    ActiveChanged,
}

pub struct FrozenWarehouseMutation(FrozenCatalog<WarehouseSaveRequest>);

impl FrozenWarehouseMutation {
    pub fn new(
        scope: Scope,
        mutation: WarehouseMutation,
    ) -> Result<(Self, PreparedWrite), FreezeError> {
        let (frozen, prepared) = FrozenCatalog::new(scope, mutation)?;
        Ok((Self(frozen), prepared))
    }

    pub async fn dispatch(
        self,
        permit: &DispatchPermit,
        client: &SessionClient,
        generation: u64,
    ) -> Result<CatalogMutationAck<Warehouse>, RequestFailure> {
        self.0.dispatch(permit, client, generation).await
    }
}

pub struct FrozenCustomerMutation(FrozenCatalog<CustomerSaveRequest>);

impl FrozenCustomerMutation {
    pub fn new(
        scope: Scope,
        mutation: CustomerMutation,
    ) -> Result<(Self, PreparedWrite), FreezeError> {
        let (frozen, prepared) = FrozenCatalog::new(scope, mutation)?;
        Ok((Self(frozen), prepared))
    }

    pub async fn dispatch(
        self,
        permit: &DispatchPermit,
        client: &SessionClient,
        generation: u64,
    ) -> Result<CatalogMutationAck<Customer>, RequestFailure> {
        self.0.dispatch(permit, client, generation).await
    }
}

pub mod warehouses {
    use super::*;

    const ROUTE: CatalogRoute = CatalogRoute::new(
        "/api/v1/catalog/warehouses",
        "Catalog.Warehouses.Read",
        "Catalog.Warehouses.Write",
    );

    pub async fn list(
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        search: Option<&str>,
        page_number: i32,
        page_size: i32,
        include_inactive: bool,
    ) -> Result<WarehousePage, RequestFailure> {
        ROUTE
            .list(
                client,
                generation,
                scope,
                PageQuery {
                    search,
                    page_number,
                    page_size,
                    include_inactive,
                },
            )
            .await
    }

    pub async fn get(
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        id: i32,
    ) -> Result<Warehouse, RequestFailure> {
        ROUTE.get(client, generation, scope, id).await
    }

    pub async fn lookup(
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        search: Option<&str>,
        limit: i32,
    ) -> Result<Vec<CatalogLookup>, RequestFailure> {
        ROUTE.lookup(client, generation, scope, search, limit).await
    }

    pub async fn permissions(
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
    ) -> Result<CatalogPermissions, RequestFailure> {
        ROUTE.permissions(client, generation, scope).await
    }
}

pub mod customers {
    use super::*;

    const ROUTE: CatalogRoute = CatalogRoute::new(
        "/api/v1/catalog/customers",
        "Catalog.Customers.Read",
        "Catalog.Customers.Write",
    );

    pub async fn list(
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        search: Option<&str>,
        page_number: i32,
        page_size: i32,
        include_inactive: bool,
    ) -> Result<CustomerPage, RequestFailure> {
        ROUTE
            .list(
                client,
                generation,
                scope,
                PageQuery {
                    search,
                    page_number,
                    page_size,
                    include_inactive,
                },
            )
            .await
    }

    pub async fn get(
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        id: i32,
    ) -> Result<Customer, RequestFailure> {
        ROUTE.get(client, generation, scope, id).await
    }

    pub async fn lookup(
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        search: Option<&str>,
        limit: i32,
    ) -> Result<Vec<CatalogLookup>, RequestFailure> {
        ROUTE.lookup(client, generation, scope, search, limit).await
    }

    pub async fn permissions(
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
    ) -> Result<CatalogPermissions, RequestFailure> {
        ROUTE.permissions(client, generation, scope).await
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CatalogRoute {
    resource: &'static str,
    read_key: &'static str,
    write_key: &'static str,
}

pub(crate) struct PageQuery<'a> {
    pub(crate) search: Option<&'a str>,
    pub(crate) page_number: i32,
    pub(crate) page_size: i32,
    pub(crate) include_inactive: bool,
}

impl CatalogRoute {
    pub(crate) const fn new(
        resource: &'static str,
        read_key: &'static str,
        write_key: &'static str,
    ) -> Self {
        Self {
            resource,
            read_key,
            write_key,
        }
    }

    pub(crate) async fn list<T: DeserializeOwned>(
        self,
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        query: PageQuery<'_>,
    ) -> Result<CatalogPage<T>, RequestFailure> {
        let PageQuery {
            search,
            page_number,
            page_size,
            include_inactive,
        } = query;
        if page_number <= 0 || !(1..=200).contains(&page_size) || !valid_search(search) {
            return Err(bad_query());
        }
        let route = {
            let mut query = search_query(search);
            query.append_pair("pageNumber", &page_number.to_string());
            query.append_pair("pageSize", &page_size.to_string());
            query.append_pair(
                "includeInactive",
                if include_inactive { "true" } else { "false" },
            );
            format!("{}?{}", self.resource, query.finish())
        };
        let page: CatalogPage<T> = client
            .send_scoped(generation, scope, ProtectedRequest::get(&route))
            .await?;
        if page.page_number != page_number
            || page.page_size != page_size
            || page.total_count < 0
            || page.items.len() > page_size as usize
        {
            return Err(bad_response());
        }
        Ok(page)
    }

    pub(crate) async fn get<T: CatalogEntity>(
        self,
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        id: i32,
    ) -> Result<T, RequestFailure> {
        if id <= 0 {
            return Err(bad_query());
        }
        let route = format!("{}/{id}", self.resource);
        let item: T = client
            .send_scoped(generation, scope, ProtectedRequest::get(&route))
            .await?;
        if item.identity().0 != id {
            return Err(bad_response());
        }
        Ok(item)
    }

    pub(crate) async fn lookup(
        self,
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
        search: Option<&str>,
        limit: i32,
    ) -> Result<Vec<CatalogLookup>, RequestFailure> {
        if !(1..=200).contains(&limit) || !valid_search(search) {
            return Err(bad_query());
        }
        let route = {
            let mut query = search_query(search);
            query.append_pair("limit", &limit.to_string());
            format!("{}/lookup?{}", self.resource, query.finish())
        };
        let items = client
            .send_scoped_list(generation, scope, ProtectedRequest::get(&route))
            .await?;
        if items.len() > limit as usize {
            return Err(bad_response());
        }
        Ok(items)
    }

    pub(crate) async fn permissions(
        self,
        client: &SessionClient,
        generation: u64,
        scope: &Scope,
    ) -> Result<CatalogPermissions, RequestFailure> {
        let read = permission(client, generation, scope, self.read_key).await?;
        let write = permission(client, generation, scope, self.write_key).await?;
        Ok(CatalogPermissions { read, write })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decision {
    permission_key: String,
    is_allowed: bool,
}

async fn permission(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    key: &str,
) -> Result<bool, RequestFailure> {
    let route = format!("/api/v1/security/permissions/check?key={key}");
    let decision: Decision = client
        .send_scoped(generation, scope, ProtectedRequest::get(&route))
        .await?;
    if decision.permission_key != key {
        return Err(bad_response());
    }
    Ok(decision.is_allowed)
}

fn valid_search(search: Option<&str>) -> bool {
    search.is_none_or(|value| value.encode_utf16().count() <= 256 && !value.contains('\0'))
}

fn search_query(search: Option<&str>) -> form_urlencoded::Serializer<'static, String> {
    let mut query = form_urlencoded::Serializer::new(String::new());
    if let Some(search) = search {
        query.append_pair("search", search);
    }
    query
}

fn bad_query() -> RequestFailure {
    RequestFailure::new(ClientError::Validation, Delivery::NotSent)
}

fn bad_response() -> RequestFailure {
    RequestFailure::new(ClientError::Protocol, Delivery::Response(200))
}

pub(crate) trait CatalogEntity: DeserializeOwned {
    fn identity(&self) -> (i32, bool);
}

impl CatalogEntity for Warehouse {
    fn identity(&self) -> (i32, bool) {
        (self.id.get(), self.is_active)
    }
}

impl CatalogEntity for Customer {
    fn identity(&self) -> (i32, bool) {
        (self.id.get(), self.is_active)
    }
}

impl CatalogEntity for Product {
    fn identity(&self) -> (i32, bool) {
        (self.id.get(), self.is_active)
    }
}

trait SaveBody: Serialize {
    type Item: CatalogEntity;
    const CATALOG: Catalog;

    fn matches(&self, item: &Self::Item) -> bool;
    fn valid(&self) -> bool;
}

impl SaveBody for WarehouseSaveRequest {
    type Item = Warehouse;
    const CATALOG: Catalog = Catalog::Warehouses;

    fn matches(&self, item: &Warehouse) -> bool {
        self.code == item.code && self.name == item.name && self.address == item.address
    }

    fn valid(&self) -> bool {
        required_text(&self.code, 32)
            && required_text(&self.name, 256)
            && optional_text(&self.address, 500)
    }
}

impl SaveBody for CustomerSaveRequest {
    type Item = Customer;
    const CATALOG: Catalog = Catalog::Customers;

    fn matches(&self, item: &Customer) -> bool {
        self.code == item.code
            && self.name == item.name
            && self.address == item.address
            && self.phone == item.phone
            && self.tax_code == item.tax_code
    }

    fn valid(&self) -> bool {
        required_text(&self.code, 32)
            && required_text(&self.name, 256)
            && optional_text(&self.address, 500)
            && optional_text(&self.phone, 64)
            && optional_text(&self.tax_code, 32)
    }
}

fn required_text(text: &str, limit: usize) -> bool {
    text.encode_utf16().count() <= limit
        && !text.contains('\0')
        && text
            .chars()
            .any(|ch| !matches!(ch, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{a0}'))
}

fn optional_text(text: &Option<String>, limit: usize) -> bool {
    text.as_ref()
        .is_none_or(|text| text.encode_utf16().count() <= limit)
}

struct FrozenCatalog<S> {
    wire: FrozenReadback,
    mutation: CatalogMutation<S>,
}

impl<S: SaveBody> FrozenCatalog<S> {
    fn new(
        scope: Scope,
        mutation: CatalogMutation<S>,
    ) -> Result<(Self, PreparedWrite), FreezeError> {
        let (kind, target, raw) = match &mutation {
            CatalogMutation::Create(body) => (
                ReadbackKind::CatalogCreate(S::CATALOG),
                None,
                save_json(body)?,
            ),
            CatalogMutation::Update { id, body } => (
                ReadbackKind::CatalogUpdate(S::CATALOG),
                Some(i64::from(*id)),
                save_json(body)?,
            ),
            CatalogMutation::SetActive { id, is_active } => (
                ReadbackKind::CatalogSetActive(S::CATALOG),
                Some(i64::from(*id)),
                serde_json::to_string(&SetActiveBody {
                    is_active: *is_active,
                })
                .map_err(|_| FreezeError::InvalidRequest)?,
            ),
        };
        let (wire, prepared) = FrozenReadback::new(scope, kind, target, &raw)?;
        Ok((Self { wire, mutation }, prepared))
    }

    async fn dispatch(
        self,
        permit: &DispatchPermit,
        client: &SessionClient,
        generation: u64,
    ) -> Result<CatalogMutationAck<S::Item>, RequestFailure> {
        self.wire
            .dispatch(permit, client, generation, |raw| match &self.mutation {
                CatalogMutation::Create(body) => saved(raw, body, None),
                CatalogMutation::Update { id, body } => saved(raw, body, Some(*id)),
                CatalogMutation::SetActive { .. } => {
                    decode_success::<Empty>(raw)?;
                    Ok(CatalogMutationAck::ActiveChanged)
                }
            })
            .await
    }
}

fn save_json<S: SaveBody>(body: &S) -> Result<String, FreezeError> {
    if !body.valid() {
        return Err(FreezeError::InvalidRequest);
    }
    serde_json::to_string(body).map_err(|_| FreezeError::InvalidRequest)
}

fn saved<S: SaveBody>(
    raw: &str,
    body: &S,
    target_id: Option<i32>,
) -> serde_json::Result<CatalogMutationAck<S::Item>> {
    let item: S::Item = decode_success(raw)?;
    let (actual_id, active) = item.identity();
    if !(target_id.map_or(active, |target_id| target_id == actual_id) && body.matches(&item)) {
        return Err(<serde_json::Error as serde::de::Error>::custom(
            "unmatched Catalog write acknowledgement",
        ));
    }
    Ok(CatalogMutationAck::Saved(item))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetActiveBody {
    is_active: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
