//! Wire types at the HTTP boundary. These are independent of editor state.

use serde::{Deserialize, Deserializer, Serialize, de};
use std::{fmt, marker::PhantomData};

pub use crate::scalar::{
    CalendarDate, CanonicalVersion, DocumentDate, DocumentId, InputDecimal, OutputDecimal,
    PositiveInt32, ReceiptVersion, SalesCursor, SalesLineId, SalesVersion, SecurityRevision,
    UtcInstant, WireCount,
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Success<T> {
    pub data: T,
}

/// Read a wire record, rejecting positional JSON arrays even if they have the
/// same values as its named fields.
pub fn decode_object<T: de::DeserializeOwned>(raw: &str) -> serde_json::Result<T> {
    serde_json::from_str::<Object<T>>(raw).map(|object| object.0)
}

/// Decode the successful envelope of an endpoint whose data is a record.
/// For array-valued endpoint data, use decode_list.
pub fn decode_success<T: de::DeserializeOwned>(raw: &str) -> serde_json::Result<T> {
    decode_object::<Success<Object<T>>>(raw).map(|envelope| envelope.data.0)
}

/// Read endpoints such as Catalog lookup and Security lists return arrays of
/// objects inside the success envelope.
pub fn decode_list<T: de::DeserializeOwned>(raw: &str) -> serde_json::Result<Vec<T>> {
    decode_object::<Success<Vec<Object<T>>>>(raw)
        .map(|envelope| envelope.data.into_iter().map(|item| item.0).collect())
}

struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        de.deserialize_map(ObjectVisitor(PhantomData))
    }
}

fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<T, D::Error> {
    Object::<T>::deserialize(de).map(|value| value.0)
}

pub(crate) fn objects<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    de: D,
) -> Result<Vec<T>, D::Error> {
    Vec::<Object<T>>::deserialize(de).map(|values| values.into_iter().map(|item| item.0).collect())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    #[serde(deserialize_with = "object")]
    pub error: ApiError,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiError {
    pub code: String,
    pub message: String,
    #[serde(deserialize_with = "objects")]
    pub details: Vec<ErrorDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorDetail {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

// Authentication request and response intentionally omit Debug to keep
// credentials and tokens out of diagnostics.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    #[serde(deserialize_with = "login_username")]
    pub username: String,
    #[serde(deserialize_with = "login_password")]
    pub password: String,
}

fn login_username<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    let value = String::deserialize(de)?;
    if value.trim().is_empty() || value.encode_utf16().count() > 256 {
        return Err(de::Error::custom("invalid username length"));
    }
    Ok(value)
}

fn login_password<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    let value = String::deserialize(de)?;
    if !(1..=72).contains(&value.len()) {
        return Err(de::Error::custom("invalid password length"));
    }
    Ok(value)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Authenticated {
    pub access_token: String,
    pub expires_at_utc: UtcInstant,
    #[serde(deserialize_with = "object")]
    pub user: CurrentUser,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurrentUser {
    pub user_id: PositiveInt32,
    pub username: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Logout {}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub read: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductSaveRequest {
    pub code: String,
    pub name: String,
    pub unit: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Product {
    pub id: PositiveInt32,
    pub code: String,
    pub name: String,
    pub unit: String,
    pub is_active: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecurityMutationRequest {
    #[serde(deserialize_with = "security_enum::<_, 1>")]
    pub target: i32,
    #[serde(deserialize_with = "security_enum::<_, 5>")]
    pub operation: i32,
    #[serde(
        default,
        deserialize_with = "security_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_id: Option<i32>,
    #[serde(
        default,
        deserialize_with = "security_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub related_id: Option<i32>,
    #[serde(
        default,
        deserialize_with = "optional_text::<_, 100>",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional_text::<_, 100>",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional_text::<_, 254>",
        skip_serializing_if = "Option::is_none"
    )]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_active: Option<bool>,
    #[serde(
        default,
        deserialize_with = "optional_text::<_, 72>",
        skip_serializing_if = "Option::is_none"
    )]
    pub password: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional_text::<_, 100>",
        skip_serializing_if = "Option::is_none"
    )]
    pub permission_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<SecurityRevision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_related_revision: Option<SecurityRevision>,
    #[serde(
        default,
        deserialize_with = "security_correlation",
        skip_serializing_if = "Option::is_none"
    )]
    pub correlation_id: Option<String>,
}

fn security_enum<'de, D: Deserializer<'de>, const MAX: i32>(de: D) -> Result<i32, D::Error> {
    let value = i32::deserialize(de)?;
    if !(0..=MAX).contains(&value) {
        return Err(de::Error::custom("invalid security enum value"));
    }
    Ok(value)
}

fn security_id<'de, D: Deserializer<'de>>(de: D) -> Result<Option<i32>, D::Error> {
    let value = Option::<i32>::deserialize(de)?;
    if value.is_some_and(|id| id < 0) {
        return Err(de::Error::custom("expected nonnegative JSON Int32"));
    }
    Ok(value)
}

fn security_correlation<'de, D: Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    let value = Option::<String>::deserialize(de)?;
    if let Some(value) = &value {
        let canonical = value.len() == 36
            && value.bytes().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
            });
        if !canonical || value == "00000000-0000-0000-0000-000000000000" {
            return Err(de::Error::custom(
                "expected canonical nonzero correlation UUID",
            ));
        }
    }
    Ok(value)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptSaveLine {
    pub product_id: PositiveInt32,
    pub quantity: InputDecimal<14, true>,
    pub unit_cost: InputDecimal<15, false>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptCreateRequest {
    pub receipt_date: DocumentDate,
    pub warehouse_id: PositiveInt32,
    pub employee_id: PositiveInt32,
    #[serde(default, deserialize_with = "optional_text::<_, 1000>")]
    pub note: Option<String>,
    #[serde(deserialize_with = "document_lines")]
    pub lines: Vec<ReceiptSaveLine>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptUpdateRequest {
    pub receipt_date: DocumentDate,
    pub warehouse_id: PositiveInt32,
    pub employee_id: PositiveInt32,
    #[serde(default, deserialize_with = "optional_text::<_, 1000>")]
    pub note: Option<String>,
    #[serde(deserialize_with = "document_lines")]
    pub lines: Vec<ReceiptSaveLine>,
    pub expected_version: ReceiptVersion,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptPostRequest {
    pub expected_version: ReceiptVersion,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalesSaveLine {
    pub sale_line_id: SalesLineId,
    pub product_id: PositiveInt32,
    pub qty: InputDecimal<14, true>,
    pub unit_price: InputDecimal<15, false>,
    pub is_gift: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalesCreateRequest {
    pub sale_date: DocumentDate,
    pub customer_id: PositiveInt32,
    pub warehouse_id: PositiveInt32,
    pub employee_id: PositiveInt32,
    #[serde(default, deserialize_with = "optional_text::<_, 1000>")]
    pub note: Option<String>,
    #[serde(deserialize_with = "new_sales_lines")]
    pub lines: Vec<SalesSaveLine>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalesUpdateRequest {
    pub sale_date: DocumentDate,
    pub customer_id: PositiveInt32,
    pub warehouse_id: PositiveInt32,
    pub employee_id: PositiveInt32,
    #[serde(default, deserialize_with = "optional_text::<_, 1000>")]
    pub note: Option<String>,
    #[serde(deserialize_with = "document_lines")]
    pub lines: Vec<SalesSaveLine>,
    pub expected_version: SalesVersion,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalesPostRequest {
    pub expected_version: SalesVersion,
}

fn optional_text<'de, D: Deserializer<'de>, const MAX: usize>(
    de: D,
) -> Result<Option<String>, D::Error> {
    let text = Option::<String>::deserialize(de)?;
    if text
        .as_ref()
        .is_some_and(|text| text.contains('\0') || text.encode_utf16().count() > MAX)
    {
        return Err(de::Error::custom("invalid wire text"));
    }
    Ok(text)
}

fn document_lines<'de, D, T>(de: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let lines = objects(de)?;
    if (1..=200).contains(&lines.len()) {
        Ok(lines)
    } else {
        Err(de::Error::custom("expected 1 to 200 document lines"))
    }
}

fn new_sales_lines<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<SalesSaveLine>, D::Error> {
    let lines: Vec<SalesSaveLine> = document_lines(de)?;
    if lines.iter().all(|line| line.sale_line_id.as_str() == "0") {
        Ok(lines)
    } else {
        Err(de::Error::custom("sales create requires new line ID \"0\""))
    }
}

// This deserializer makes a nullable field required (null and missing differ).
fn required_nullable<'de, D, T>(de: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(de)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptPost {
    pub receipt_id: DocumentId,
    pub status: PostedStatus,
    pub posted_at_utc: UtcInstant,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalesPost {
    pub sale_id: DocumentId,
    pub status: PostedStatus,
    pub posted_at_utc: UtcInstant,
    pub version: CanonicalVersion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PostedStatus {
    Posted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentStatus {
    Draft,
    Posted,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptDetail {
    pub receipt_id: DocumentId,
    pub receipt_number: String,
    pub receipt_date: DocumentDate,
    pub warehouse_id: PositiveInt32,
    #[serde(deserialize_with = "required_nullable")]
    pub warehouse_display_name: Option<String>,
    pub warehouse_is_active: bool,
    pub employee_id: PositiveInt32,
    #[serde(deserialize_with = "required_nullable")]
    pub employee_display_name: Option<String>,
    pub employee_is_active: bool,
    pub status: DocumentStatus,
    #[serde(deserialize_with = "required_nullable")]
    pub note: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub posted_at_utc: Option<UtcInstant>,
    pub version: ReceiptVersion,
    #[serde(deserialize_with = "document_lines")]
    pub lines: Vec<ReceiptDetailLine>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptDetailLine {
    pub receipt_line_id: DocumentId,
    pub line_number: PositiveInt32,
    pub product_id: PositiveInt32,
    pub quantity: OutputDecimal<4, true, false>,
    pub unit_cost: OutputDecimal<4, true, false>,
    #[serde(deserialize_with = "required_nullable")]
    pub product_display_name: Option<String>,
    pub product_is_active: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalesDetail {
    pub sale_id: DocumentId,
    pub sale_number: String,
    pub sale_date: CalendarDate,
    pub customer_id: PositiveInt32,
    pub warehouse_id: PositiveInt32,
    pub employee_id: PositiveInt32,
    pub status: DocumentStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub posted_at_utc: Option<UtcInstant>,
    pub version: CanonicalVersion,
    #[serde(deserialize_with = "document_lines")]
    pub lines: Vec<SalesDetailLine>,
    pub total_amount: OutputDecimal<4, false, false>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_cost: Option<OutputDecimal<4, false, false>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gross_profit: Option<OutputDecimal<4, false, true>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer_display_name: Option<String>,
    pub customer_is_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warehouse_display_name: Option<String>,
    pub warehouse_is_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub employee_display_name: Option<String>,
    pub employee_is_active: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalesDetailLine {
    pub sale_line_id: DocumentId,
    pub line_no: PositiveInt32,
    pub product_id: PositiveInt32,
    pub unit: String,
    pub qty: OutputDecimal<4, false, false>,
    pub unit_price: OutputDecimal<4, false, false>,
    pub is_gift: bool,
    pub line_amount: OutputDecimal<4, false, false>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub posted_unit_cost: Option<OutputDecimal<8, false, false>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_amount: Option<OutputDecimal<4, false, false>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_display_name: Option<String>,
    pub product_is_active: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    bound(deserialize = "T: Deserialize<'de>")
)]
pub struct Web3Page<T> {
    #[serde(deserialize_with = "objects")]
    pub items: Vec<T>,
    pub page_number: PositiveInt32,
    pub page_size: PositiveInt32,
    pub total_count: WireCount,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StockBalance {
    pub warehouse_id: PositiveInt32,
    pub warehouse_code: String,
    pub warehouse_name: String,
    pub warehouse_is_active: bool,
    pub product_id: PositiveInt32,
    pub product_code: String,
    pub product_name: String,
    pub product_is_active: bool,
    pub quantity: OutputDecimal<4, true, false>,
    pub inventory_value: OutputDecimal<4, true, false>,
    #[serde(deserialize_with = "required_nullable")]
    pub average_unit_cost: Option<OutputDecimal<8, true, false>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StockCard {
    pub warehouse_id: PositiveInt32,
    pub warehouse_code: String,
    pub warehouse_name: String,
    pub warehouse_is_active: bool,
    pub product_id: PositiveInt32,
    pub product_code: String,
    pub product_name: String,
    pub product_is_active: bool,
    pub ledger_id: DocumentId,
    pub posted_at_utc: UtcInstant,
    pub document_type: String,
    pub document_id: DocumentId,
    pub document_number: String,
    pub quantity_change: OutputDecimal<4, true, true>,
    pub value_change: OutputDecimal<4, true, true>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalesList {
    #[serde(deserialize_with = "objects")]
    pub items: Vec<SalesListRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<SalesCursor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_cursor: Option<SalesCursor>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalesListRow {
    pub sale_id: DocumentId,
    pub sale_number: String,
    pub sale_date: CalendarDate,
    pub customer_id: PositiveInt32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer_display_name: Option<String>,
    pub warehouse_id: PositiveInt32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warehouse_display_name: Option<String>,
    pub employee_id: PositiveInt32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub employee_display_name: Option<String>,
    pub status: DocumentStatus,
    pub line_count: i32,
    pub total_amount: OutputDecimal<4, false, false>,
}
