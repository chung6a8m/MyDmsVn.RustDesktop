//! WEB2 reads and fenced WEB4/WEB5 writes for sales receipts.

use std::collections::HashSet;

use client_core::{
    drafts::{DraftId, Scope},
    recovery::{DispatchPermit, OperationKind, PreparedWrite, RecoveryProtocol},
};
use serde::Deserialize;
use url::form_urlencoded;

use crate::{
    auth::{ClientError, ProtectedRequest, SessionClient},
    scalar::canonical_version,
    transport::{Delivery, RequestFailure},
    web4::{FrozenMutation, OriginalOutcome, amount, document_number, text},
};

pub use crate::{
    dto::{
        CalendarDate, DocumentStatus, SalesCreateRequest, SalesCursor, SalesDetail,
        SalesDetailLine, SalesList, SalesListRow, SalesPost, SalesPostRequest, SalesSaveLine,
        SalesUpdateRequest,
    },
    web4::FreezeError,
};

const SALES: &str = "/api/v1/sales-receipts";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SalesListQuery<'a> {
    pub from_date: Option<&'a str>,
    pub to_date: Option<&'a str>,
    pub customer_id: Option<i32>,
    pub warehouse_id: Option<i32>,
    pub employee_id: Option<i32>,
    pub status: Option<DocumentStatus>,
    pub product_id: Option<i32>,
    pub search: Option<&'a str>,
    pub page_size: i32,
    pub cursor: Option<&'a SalesCursor>,
}

impl Default for SalesListQuery<'_> {
    fn default() -> Self {
        Self {
            from_date: None,
            to_date: None,
            customer_id: None,
            warehouse_id: None,
            employee_id: None,
            status: None,
            product_id: None,
            search: None,
            page_size: 25,
            cursor: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SalesCapabilities {
    pub read: bool,
    pub write: bool,
    pub post: bool,
}

pub async fn capabilities(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
) -> Result<SalesCapabilities, RequestFailure> {
    client
        .send_scoped(
            generation,
            scope,
            ProtectedRequest::get("/api/v1/auth/capabilities?feature=sales"),
        )
        .await
}

pub async fn get(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    id: i64,
) -> Result<SalesDetail, RequestFailure> {
    if id <= 0 {
        return Err(bad_query());
    }
    let route = format!("{SALES}/{id}");
    let detail: SalesDetail = client
        .send_scoped(generation, scope, ProtectedRequest::get(&route))
        .await?;
    if detail.sale_id.get() != id || !valid_detail(&detail) {
        return Err(bad_response());
    }
    Ok(detail)
}

pub async fn list(
    client: &SessionClient,
    generation: u64,
    scope: &Scope,
    query: SalesListQuery<'_>,
) -> Result<SalesList, RequestFailure> {
    let route = list_route(query)?;
    let page: SalesList = client
        .send_scoped(generation, scope, ProtectedRequest::get(&route))
        .await?;
    if !valid_page(&page, query) {
        return Err(bad_response());
    }
    Ok(page)
}

fn list_route(query: SalesListQuery<'_>) -> Result<String, RequestFailure> {
    let search = query.search.map(str::trim);
    if !(1..=200).contains(&query.page_size)
        || matches!((query.from_date, query.to_date), (Some(from), Some(to)) if from > to)
        || search.is_some_and(|value| !text(value, 256))
    {
        return Err(bad_query());
    }
    let mut params = form_urlencoded::Serializer::new(String::new());
    for (key, date) in [("fromDate", query.from_date), ("toDate", query.to_date)] {
        if let Some(date) = date {
            CalendarDate::try_from(date.to_owned()).map_err(|_| bad_query())?;
            params.append_pair(key, date);
        }
    }
    for (key, id) in [
        ("customerId", query.customer_id),
        ("warehouseId", query.warehouse_id),
        ("employeeId", query.employee_id),
    ] {
        append_id(&mut params, key, id)?;
    }
    if let Some(status) = query.status {
        params.append_pair(
            "status",
            match status {
                DocumentStatus::Draft => "Draft",
                DocumentStatus::Posted => "Posted",
            },
        );
    }
    append_id(&mut params, "productId", query.product_id)?;
    if let Some(search) = search.filter(|value| !value.is_empty()) {
        params.append_pair("search", search);
    }
    params.append_pair("pageSize", &query.page_size.to_string());
    if let Some(cursor) = query.cursor {
        params.append_pair("cursor", cursor.as_str());
    }
    Ok(format!("{SALES}?{}", params.finish()))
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

fn valid_page(page: &SalesList, query: SalesListQuery<'_>) -> bool {
    let matches = |filter, value| Option::<i32>::is_none_or(filter, |id| id == value);
    page.items.len() <= query.page_size as usize
        && (query.cursor.is_some() || page.previous_cursor.is_none())
        && page
            .items
            .windows(2)
            .all(|rows| rows[0].sale_id.get() > rows[1].sale_id.get())
        && page.items.iter().all(|row| {
            let date = row.sale_date.as_str();
            date != "0001-01-01"
                && query.from_date.is_none_or(|from| from <= date)
                && query.to_date.is_none_or(|to| date <= to)
                && matches(query.customer_id, row.customer_id.get())
                && matches(query.warehouse_id, row.warehouse_id.get())
                && matches(query.employee_id, row.employee_id.get())
                && query.status.is_none_or(|status| row.status == status)
                && (1..=200).contains(&row.line_count)
                && document_number(&row.sale_number, "SA")
                && amount::<24, false>(row.total_amount.as_str()).is_ok()
        })
}

fn valid_detail(detail: &SalesDetail) -> bool {
    let posted = detail.status == DocumentStatus::Posted;
    if detail.sale_date.as_str() == "0001-01-01"
        || !document_number(&detail.sale_number, "SA")
        || detail.note.as_deref().is_some_and(|note| !text(note, 1000))
        || detail.posted_at_utc.is_some() != posted
        || detail.total_cost.is_some() != posted
        || detail.gross_profit.is_some() != posted
        || amount::<24, false>(detail.total_amount.as_str()).is_err()
        || detail
            .total_cost
            .as_ref()
            .is_some_and(|cost| amount::<24, false>(cost.as_str()).is_err())
        || detail.gross_profit.as_ref().is_some_and(|profit| {
            amount::<24, false>(profit.as_str().trim_start_matches('-')).is_err()
        })
    {
        return false;
    }
    let mut ids = HashSet::new();
    detail.lines.iter().enumerate().all(|(index, line)| {
        line.line_no.get() as usize == index + 1
            && ids.insert(line.sale_line_id.get())
            && text(&line.unit, 32)
            && !line.unit.trim().is_empty()
            && amount::<14, true>(line.qty.as_str()).is_ok()
            && amount::<15, false>(line.unit_price.as_str()).is_ok()
            && amount::<24, false>(line.line_amount.as_str()).is_ok()
            && line.posted_unit_cost.is_some() == posted
            && line.cost_amount.is_some() == posted
            && line.posted_unit_cost.as_ref().is_none_or(|cost| {
                cost.as_str()
                    .split('.')
                    .next()
                    .is_some_and(|whole| whole.len() <= 20)
            })
            && line
                .cost_amount
                .as_ref()
                .is_none_or(|cost| amount::<24, false>(cost.as_str()).is_ok())
    })
}

#[derive(Debug)]
pub enum SalesMutation {
    Create(SalesCreateRequest),
    Update { id: i64, body: SalesUpdateRequest },
    Post { id: i64, body: SalesPostRequest },
}

#[derive(Debug)]
pub enum SalesMutationAck {
    Draft(Box<SalesDetail>),
    Posted(SalesPost),
}

pub struct FrozenSalesMutation {
    wire: FrozenMutation,
    mutation: SalesMutation,
}

impl FrozenSalesMutation {
    pub fn new(
        scope: Scope,
        protocol: RecoveryProtocol,
        draft_id: Option<DraftId>,
        mutation: SalesMutation,
    ) -> Result<(Self, PreparedWrite), FreezeError> {
        let (kind, target, raw) = match &mutation {
            SalesMutation::Create(body) => (
                OperationKind::SalesCreate,
                None,
                serde_json::to_string(body),
            ),
            SalesMutation::Update { id, body } => {
                let mut saved = HashSet::new();
                if !body.lines.iter().all(|line| {
                    let id = line.sale_line_id.as_str();
                    id == "0" || saved.insert(id)
                }) {
                    return Err(FreezeError::InvalidRequest);
                }
                (
                    OperationKind::SalesUpdate,
                    Some(*id),
                    serde_json::to_string(body),
                )
            }
            SalesMutation::Post { id, body } => (
                OperationKind::SalesPost,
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
    ) -> Result<SalesMutationAck, RequestFailure> {
        let result = self
            .wire
            .dispatch(permit, client, generation)
            .await?
            .into_data();
        match (&self.mutation, result) {
            (SalesMutation::Create(body), OriginalOutcome::SalesDraft(detail))
                if matches_save(
                    &detail,
                    body.sale_date.as_str(),
                    body.customer_id.get(),
                    body.warehouse_id.get(),
                    body.employee_id.get(),
                    body.note.as_deref(),
                    &body.lines,
                ) =>
            {
                Ok(SalesMutationAck::Draft(Box::new(detail)))
            }
            (SalesMutation::Update { body, .. }, OriginalOutcome::SalesDraft(detail))
                if version_changed(body.expected_version.as_str(), detail.version.as_str())
                    && matches_save(
                        &detail,
                        body.sale_date.as_str(),
                        body.customer_id.get(),
                        body.warehouse_id.get(),
                        body.employee_id.get(),
                        body.note.as_deref(),
                        &body.lines,
                    ) =>
            {
                Ok(SalesMutationAck::Draft(Box::new(detail)))
            }
            (SalesMutation::Post { body, .. }, OriginalOutcome::SalesPosted(posted))
                if version_changed(body.expected_version.as_str(), posted.version.as_str()) =>
            {
                Ok(SalesMutationAck::Posted(posted))
            }
            _ => Err(bad_response()),
        }
    }
}

fn version_changed(expected: &str, actual: &str) -> bool {
    canonical_version(expected).is_some_and(|expected| expected != actual)
}

fn matches_save(
    detail: &SalesDetail,
    date: &str,
    customer_id: i32,
    warehouse_id: i32,
    employee_id: i32,
    note: Option<&str>,
    lines: &[SalesSaveLine],
) -> bool {
    detail.sale_date.as_str() == date
        && detail.customer_id.get() == customer_id
        && detail.warehouse_id.get() == warehouse_id
        && detail.employee_id.get() == employee_id
        && detail.note.as_deref() == note
        && detail.lines.len() == lines.len()
        && detail.lines.iter().zip(lines).all(|(actual, expected)| {
            let line_id = expected.sale_line_id.as_str();
            (line_id == "0" || line_id == actual.sale_line_id.as_str())
                && actual.product_id == expected.product_id
                && actual.is_gift == expected.is_gift
                && same_amount::<14, true>(actual.qty.as_str(), expected.qty.as_str())
                && same_amount::<15, false>(
                    actual.unit_price.as_str(),
                    expected.unit_price.as_str(),
                )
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
