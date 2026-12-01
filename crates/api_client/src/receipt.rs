//! WEB3 reads and fenced WEB4/WEB5 writes for goods receipts.

use std::collections::HashSet;

use client_core::{
    drafts::{DraftId, Scope},
    recovery::{DispatchPermit, OperationKind, PreparedWrite, RecoveryProtocol},
};
use serde::Deserialize;
use url::form_urlencoded;

use crate::{
    auth::{ClientError, ProtectedRequest, SessionClient},
    catalog::{CatalogLookup, CatalogRoute},
    transport::{Delivery, RequestFailure},
    web4::{FrozenMutation, OriginalOutcome, amount, document_number, text},
};

pub use crate::{
    dto::{
        DocumentStatus, ReceiptCreateRequest, ReceiptDetail, ReceiptPost, ReceiptPostRequest,
        ReceiptSaveLine, ReceiptUpdateRequest, StockBalance, Web3Page,
    },
    web4::FreezeError,
};

const RECEIPTS: &str = "/api/v1/goods-receipts";
const BALANCES: &str = "/api/v1/inventory/balances";
const EMPLOYEES: CatalogRoute = CatalogRoute::new(
    "/api/v1/catalog/employees",
    "Catalog.Employees.Read",
    "Catalog.Employees.Write",
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReceiptListQuery<'a> {
    pub page_number: i32,
    pub page_size: i32,
    pub warehouse_id: Option<i32>,
    pub status: Option<DocumentStatus>,
    pub search: Option<&'a str>,
}

impl Default for ReceiptListQuery<'_> {
    fn default() -> Self {
        Self {
            page_number: 1,
            page_size: 25,
            warehouse_id: None,
            status: None,
            search: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InventoryBalancesQuery<'a> {
    pub page_number: i32,
    pub page_size: i32,
    pub warehouse_id: Option<i32>,
    pub product_id: Option<i32>,
    pub search: Option<&'a str>,
}

impl Default for InventoryBalancesQuery<'_> {
    fn default() -> Self {
        Self {
            page_number: 1,
            page_size: 25,
            warehouse_id: None,
            product_id: None,
            search: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptCapabilities {
    pub read: bool,
    pub write: bool,
    pub post: bool,
}

pub async fn capabilities(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
) -> Result<ReceiptCapabilities, RequestFailure> {
    client
        .send_scoped(
            generation,
            scope,
            ProtectedRequest::get("/api/v1/auth/capabilities?feature=goods-receipts"),
        )
        .await
}

pub async fn get(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    id: i64,
) -> Result<ReceiptDetail, RequestFailure> {
    if id <= 0 {
        return Err(bad_query());
    }
    let route = format!("{RECEIPTS}/{id}");
    let detail: ReceiptDetail = client
        .send_scoped(generation, scope, ProtectedRequest::get(&route))
        .await?;
    if detail.receipt_id.get() != id || !valid_detail(&detail) {
        return Err(bad_response());
    }
    Ok(detail)
}

pub async fn list(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    query: ReceiptListQuery<'_>,
) -> Result<Web3Page<ReceiptDetail>, RequestFailure> {
    let route = {
        validate_search(query.search, 128)?;
        let mut params = page_query(query.page_number, query.page_size)?;
        append_id(&mut params, "warehouseId", query.warehouse_id)?;
        if let Some(status) = query.status {
            params.append_pair(
                "status",
                match status {
                    DocumentStatus::Draft => "Draft",
                    DocumentStatus::Posted => "Posted",
                },
            );
        }
        if let Some(search) = query.search {
            params.append_pair("search", search);
        }
        format!("{RECEIPTS}?{}", params.finish())
    };
    let page: Web3Page<ReceiptDetail> = client
        .send_scoped(generation, scope, ProtectedRequest::get(&route))
        .await?;
    if !matching_page(&page, query.page_number, query.page_size)
        || !page.items.iter().all(|item| {
            valid_detail(item)
                && query
                    .warehouse_id
                    .is_none_or(|warehouse_id| item.warehouse_id.get() == warehouse_id)
                && query.status.is_none_or(|status| item.status == status)
        })
    {
        return Err(bad_response());
    }
    Ok(page)
}

pub async fn lookup_employees(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    search: Option<&str>,
    limit: i32,
) -> Result<Vec<CatalogLookup>, RequestFailure> {
    let employees = EMPLOYEES
        .lookup(client, generation, scope, search, limit)
        .await?;
    if employees.iter().any(|employee| !employee.is_active) {
        return Err(bad_response());
    }
    Ok(employees)
}

pub async fn inventory_balances(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    query: InventoryBalancesQuery<'_>,
) -> Result<Web3Page<StockBalance>, RequestFailure> {
    let route = {
        validate_search(query.search, 256)?;
        let mut params = page_query(query.page_number, query.page_size)?;
        append_id(&mut params, "warehouseId", query.warehouse_id)?;
        append_id(&mut params, "productId", query.product_id)?;
        if let Some(search) = query.search {
            params.append_pair("search", search);
        }
        format!("{BALANCES}?{}", params.finish())
    };
    let page: Web3Page<StockBalance> = client
        .send_scoped(generation, scope, ProtectedRequest::get(&route))
        .await?;
    if !matching_page(&page, query.page_number, query.page_size)
        || !page.items.iter().all(|item| {
            query
                .warehouse_id
                .is_none_or(|warehouse_id| item.warehouse_id.get() == warehouse_id)
                && query
                    .product_id
                    .is_none_or(|product_id| item.product_id.get() == product_id)
        })
    {
        return Err(bad_response());
    }
    Ok(page)
}

fn page_query(
    page_number: i32,
    page_size: i32,
) -> Result<form_urlencoded::Serializer<'static, String>, RequestFailure> {
    if page_number < 1 || !(1..=200).contains(&page_size) {
        return Err(bad_query());
    }
    let mut params = form_urlencoded::Serializer::new(String::new());
    params.append_pair("pageNumber", &page_number.to_string());
    params.append_pair("pageSize", &page_size.to_string());
    Ok(params)
}

fn append_id(
    params: &mut form_urlencoded::Serializer<'_, String>,
    name: &str,
    id: Option<i32>,
) -> Result<(), RequestFailure> {
    if let Some(id) = id {
        if id <= 0 {
            return Err(bad_query());
        }
        params.append_pair(name, &id.to_string());
    }
    Ok(())
}

fn validate_search(search: Option<&str>, maximum: usize) -> Result<(), RequestFailure> {
    if search.is_some_and(|value| !text(value, maximum)) {
        return Err(bad_query());
    }
    Ok(())
}

fn matching_page<T>(page: &Web3Page<T>, page_number: i32, page_size: i32) -> bool {
    page.page_number.get() == page_number
        && page.page_size.get() == page_size
        && page.items.len() <= page_size as usize
}

fn valid_detail(detail: &ReceiptDetail) -> bool {
    if !document_number(&detail.receipt_number, "GR")
        || (detail.status == DocumentStatus::Posted) != detail.posted_at_utc.is_some()
        || detail.note.as_deref().is_some_and(|note| !text(note, 1000))
    {
        return false;
    }
    let mut product_ids = HashSet::new();
    let mut line_ids = HashSet::new();
    detail.lines.iter().enumerate().all(|(index, line)| {
        line.line_number.get() as usize == index + 1
            && product_ids.insert(line.product_id.get())
            && line_ids.insert(line.receipt_line_id.get())
            && amount::<14, true>(line.quantity.as_str()).is_ok()
            && amount::<15, false>(line.unit_cost.as_str()).is_ok()
    })
}

#[derive(Debug)]
pub enum ReceiptMutation {
    Create(ReceiptCreateRequest),
    Update { id: i64, body: ReceiptUpdateRequest },
    Post { id: i64, body: ReceiptPostRequest },
}

#[derive(Debug)]
pub enum ReceiptMutationAck {
    Draft(ReceiptDetail),
    Posted(ReceiptPost),
}

pub struct FrozenReceiptMutation {
    wire: FrozenMutation,
    mutation: ReceiptMutation,
}

impl FrozenReceiptMutation {
    pub fn new(
        scope: Scope,
        protocol: RecoveryProtocol,
        draft_id: Option<DraftId>,
        mutation: ReceiptMutation,
    ) -> Result<(Self, PreparedWrite), FreezeError> {
        let (kind, target, raw) = match &mutation {
            ReceiptMutation::Create(body) => {
                validate_save_lines(&body.lines)?;
                (
                    OperationKind::ReceiptCreate,
                    None,
                    serde_json::to_string(body),
                )
            }
            ReceiptMutation::Update { id, body } => {
                validate_save_lines(&body.lines)?;
                (
                    OperationKind::ReceiptUpdate,
                    Some(*id),
                    serde_json::to_string(body),
                )
            }
            ReceiptMutation::Post { id, body } => (
                OperationKind::ReceiptPost,
                Some(*id),
                serde_json::to_string(body),
            ),
        };
        let (wire, prepared) = FrozenMutation::new(
            scope,
            protocol,
            kind,
            target,
            draft_id,
            &raw.map_err(|_| FreezeError::InvalidRequest)?,
        )?;
        Ok((Self { wire, mutation }, prepared))
    }

    pub async fn dispatch(
        self,
        permit: &DispatchPermit,
        client: &SessionClient,
        generation: u64,
    ) -> Result<ReceiptMutationAck, RequestFailure> {
        let result = self
            .wire
            .dispatch(permit, client, generation)
            .await?
            .into_data();
        match (&self.mutation, result) {
            (ReceiptMutation::Create(body), OriginalOutcome::ReceiptDraft(detail))
                if matches_save(
                    &detail,
                    body.receipt_date.as_str(),
                    body.warehouse_id.get(),
                    body.employee_id.get(),
                    &body.note,
                    &body.lines,
                ) =>
            {
                Ok(ReceiptMutationAck::Draft(detail))
            }
            (ReceiptMutation::Update { body, .. }, OriginalOutcome::ReceiptDraft(detail))
                if body.expected_version != detail.version
                    && matches_save(
                        &detail,
                        body.receipt_date.as_str(),
                        body.warehouse_id.get(),
                        body.employee_id.get(),
                        &body.note,
                        &body.lines,
                    ) =>
            {
                Ok(ReceiptMutationAck::Draft(detail))
            }
            (ReceiptMutation::Post { .. }, OriginalOutcome::ReceiptPosted(posted)) => {
                Ok(ReceiptMutationAck::Posted(posted))
            }
            _ => Err(bad_response()),
        }
    }
}

fn validate_save_lines(lines: &[ReceiptSaveLine]) -> Result<(), FreezeError> {
    let mut products = HashSet::new();
    if !(1..=200).contains(&lines.len())
        || !lines
            .iter()
            .all(|line| products.insert(line.product_id.get()))
    {
        return Err(FreezeError::InvalidRequest);
    }
    Ok(())
}

fn matches_save(
    detail: &ReceiptDetail,
    date: &str,
    warehouse_id: i32,
    employee_id: i32,
    note: &Option<String>,
    lines: &[ReceiptSaveLine],
) -> bool {
    detail.receipt_date.as_str() == date
        && detail.warehouse_id.get() == warehouse_id
        && detail.employee_id.get() == employee_id
        && &detail.note == note
        && detail.lines.len() == lines.len()
        && detail.lines.iter().zip(lines).all(|(saved, expected)| {
            saved.product_id == expected.product_id
                && same_amount::<14, true>(saved.quantity.as_str(), expected.quantity.as_str())
                && same_amount::<15, false>(saved.unit_cost.as_str(), expected.unit_cost.as_str())
        })
}

fn same_amount<const DIGITS: usize, const POSITIVE: bool>(actual: &str, expected: &str) -> bool {
    amount::<DIGITS, POSITIVE>(actual).is_ok_and(|actual| {
        amount::<DIGITS, POSITIVE>(expected).is_ok_and(|expected| actual == expected)
    })
}

fn bad_query() -> RequestFailure {
    RequestFailure::new(ClientError::Validation, Delivery::NotSent)
}

fn bad_response() -> RequestFailure {
    RequestFailure::new(ClientError::Protocol, Delivery::Response(200))
}
