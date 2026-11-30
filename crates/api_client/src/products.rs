//! Product Catalog CRUD, lookup and permission checks for the pinned Host.

use client_core::{
    drafts::Scope,
    recovery::{Catalog, DispatchPermit, PreparedWrite, ReadbackKind},
};
use serde::{Deserialize, Serialize};
use url::form_urlencoded;

use crate::{
    auth::{ClientError, ProtectedRequest, SessionClient},
    dto::{PositiveInt32, Product, ProductSaveRequest, decode_success, objects},
    readback::FrozenReadback,
    transport::{Delivery, RequestFailure},
};

pub use crate::{
    readback::FreezeError,
    transport::{ProductFieldError, ProductFieldErrors},
};

const PRODUCTS: &str = "/api/v1/catalog/products";
const PRODUCT_LOOKUP: &str = "/api/v1/catalog/products/lookup";
const CHECK_PERMISSION: &str = "/api/v1/security/permissions/check";
const PRODUCTS_READ: &str = "Catalog.Products.Read";
const PRODUCTS_WRITE: &str = "Catalog.Products.Write";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProductPage {
    #[serde(deserialize_with = "objects")]
    pub items: Vec<Product>,
    pub page_number: i32,
    pub page_size: i32,
    pub total_count: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProductLookup {
    pub id: PositiveInt32,
    pub code: String,
    pub name: String,
    pub is_active: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProductPermissions {
    pub read: bool,
    pub write: bool,
}

pub async fn list(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    search: Option<&str>,
    page_number: i32,
    page_size: i32,
    include_inactive: bool,
) -> Result<ProductPage, RequestFailure> {
    if page_number <= 0 || !(1..=200).contains(&page_size) || !valid_search(search) {
        return Err(bad_query());
    }
    // The pinned Catalog binder accepts numbered pages. Sales cursor grammar
    // belongs to a different endpoint and is never attached here.
    let route = {
        let mut query = search_query(search);
        query.append_pair("pageNumber", &page_number.to_string());
        query.append_pair("pageSize", &page_size.to_string());
        query.append_pair(
            "includeInactive",
            if include_inactive { "true" } else { "false" },
        );
        format!("{PRODUCTS}?{}", query.finish())
    };
    let page: ProductPage = client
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

pub async fn get(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    id: i32,
) -> Result<Product, RequestFailure> {
    if id <= 0 {
        return Err(bad_query());
    }
    let route = format!("{PRODUCTS}/{id}");
    let product: Product = client
        .send_scoped(generation, scope, ProtectedRequest::get(&route))
        .await?;
    if product.id.get() != id {
        return Err(bad_response());
    }
    Ok(product)
}

pub async fn lookup(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    search: Option<&str>,
    limit: i32,
) -> Result<Vec<ProductLookup>, RequestFailure> {
    if !(1..=200).contains(&limit) || !valid_search(search) {
        return Err(bad_query());
    }
    let route = {
        let mut query = search_query(search);
        query.append_pair("limit", &limit.to_string());
        format!("{PRODUCT_LOOKUP}?{}", query.finish())
    };
    let products = client
        .send_scoped_list(generation, scope, ProtectedRequest::get(&route))
        .await?;
    if products.len() > limit as usize {
        return Err(bad_response());
    }
    Ok(products)
}

pub async fn permissions(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
) -> Result<ProductPermissions, RequestFailure> {
    let read = permission(client, generation, scope, PRODUCTS_READ).await?;
    let write = permission(client, generation, scope, PRODUCTS_WRITE).await?;
    Ok(ProductPermissions { read, write })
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
    let route = format!("{CHECK_PERMISSION}?key={key}");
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
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    if let Some(search) = search {
        serializer.append_pair("search", search);
    }
    serializer
}

fn bad_query() -> RequestFailure {
    RequestFailure::new(ClientError::Validation, Delivery::NotSent)
}

fn bad_response() -> RequestFailure {
    RequestFailure::new(ClientError::Protocol, Delivery::Response(200))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProductMutation {
    Create(ProductSaveRequest),
    Update { id: i32, body: ProductSaveRequest },
    SetActive { id: i32, is_active: bool },
}

#[derive(Debug, Eq, PartialEq)]
pub enum ProductMutationAck {
    Saved(Product),
    ActiveChanged,
}

pub struct FrozenProductMutation {
    inner: FrozenReadback,
    expected: ProductMutation,
}

impl FrozenProductMutation {
    pub fn new(
        scope: Scope,
        mutation: ProductMutation,
    ) -> Result<(Self, PreparedWrite), FreezeError> {
        let (kind, target, raw) = match &mutation {
            ProductMutation::Create(body) => (
                ReadbackKind::CatalogCreate(Catalog::Products),
                None,
                serde_json::to_string(body),
            ),
            ProductMutation::Update { id, body } => (
                ReadbackKind::CatalogUpdate(Catalog::Products),
                Some(i64::from(*id)),
                serde_json::to_string(body),
            ),
            ProductMutation::SetActive { id, is_active } => (
                ReadbackKind::CatalogSetActive(Catalog::Products),
                Some(i64::from(*id)),
                serde_json::to_string(&SetActiveBody {
                    is_active: *is_active,
                }),
            ),
        };
        let (inner, prepared) = FrozenReadback::new(
            scope,
            kind,
            target,
            &raw.map_err(|_| FreezeError::InvalidRequest)?,
        )?;
        Ok((
            Self {
                inner,
                expected: mutation,
            },
            prepared,
        ))
    }

    pub async fn dispatch(
        self,
        permit: &DispatchPermit,
        client: &SessionClient,
        generation: u64,
    ) -> Result<ProductMutationAck, RequestFailure> {
        self.inner
            .dispatch(permit, client, generation, |raw| {
                self.expected.decode_ack(raw)
            })
            .await
    }
}

impl ProductMutation {
    fn decode_ack(&self, raw: &str) -> serde_json::Result<ProductMutationAck> {
        let dto = match self {
            Self::Create(body) | Self::Update { body, .. } => body,
            Self::SetActive { .. } => {
                decode_success::<ActiveAck>(raw)?;
                return Ok(ProductMutationAck::ActiveChanged);
            }
        };
        let product: Product = decode_success(raw)?;
        let matches_identity = match self {
            Self::Update { id, .. } => product.id.get() == *id,
            Self::Create(_) => product.is_active,
            Self::SetActive { .. } => unreachable!("handled active acknowledgement"),
        };
        if !matches_identity
            || product.code != dto.code
            || product.name != dto.name
            || product.unit != dto.unit
        {
            return Err(<serde_json::Error as serde::de::Error>::custom(
                "unmatched Product write acknowledgement",
            ));
        }
        Ok(ProductMutationAck::Saved(product))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetActiveBody {
    is_active: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActiveAck {}
