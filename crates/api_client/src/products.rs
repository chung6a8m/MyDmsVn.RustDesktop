//! Product Catalog CRUD, lookup and permission checks for the pinned Host.

use client_core::{
    drafts::Scope,
    recovery::{Catalog, DispatchPermit, PreparedWrite, ReadbackKind},
};
use serde::{Deserialize, Serialize};

use crate::{
    auth::SessionClient,
    catalog::{CatalogLookup, CatalogPage, CatalogPermissions, CatalogRoute, PageQuery},
    dto::{Product, ProductSaveRequest, decode_success},
    readback::FrozenReadback,
    transport::RequestFailure,
};

pub use crate::{
    readback::FreezeError,
    transport::{ProductFieldError, ProductFieldErrors},
};

const ROUTE: CatalogRoute = CatalogRoute::new(
    "/api/v1/catalog/products",
    "Catalog.Products.Read",
    "Catalog.Products.Write",
);

pub type ProductPage = CatalogPage<Product>;
pub type ProductLookup = CatalogLookup;
pub type ProductPermissions = CatalogPermissions;

pub async fn list(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    search: Option<&str>,
    page_number: i32,
    page_size: i32,
    include_inactive: bool,
) -> Result<ProductPage, RequestFailure> {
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
) -> Result<Product, RequestFailure> {
    ROUTE.get(client, generation, scope, id).await
}

pub async fn lookup(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    search: Option<&str>,
    limit: i32,
) -> Result<Vec<ProductLookup>, RequestFailure> {
    ROUTE.lookup(client, generation, scope, search, limit).await
}

pub async fn permissions(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
) -> Result<ProductPermissions, RequestFailure> {
    ROUTE.permissions(client, generation, scope).await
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
