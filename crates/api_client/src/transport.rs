use std::{fmt, time::Duration};

use reqwest::{
    Client, ClientBuilder, Url,
    header::{self, HeaderValue},
    redirect, retry,
};
use serde::de::DeserializeOwned;

use crate::dto::{ApiError, Failure, decode_list, decode_object, decode_success};

pub use reqwest::{Method, header::HeaderMap};

pub(crate) const MAX_REQUEST_BODY: usize = 1_048_576;
const MAX_AUTH_OR_ERROR_BODY: usize = 1_048_576;
// Receipt list rows include all receipt lines. A legal 200-item page can
// exceed the host's unrelated request and retained-operation body limits.
const MAX_BUSINESS_RESPONSE_BODY: usize = 64 * 1_048_576;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientError {
    Configuration,
    Busy,
    SessionChanged,
    AuthenticationRequired,
    Forbidden,
    Validation,
    Conflict,
    Network,
    Redirect,
    Protocol,
    Http(u16),
}

impl fmt::Display for ClientError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration => out.write_str("Invalid HTTPS server configuration"),
            Self::Busy => out.write_str("An authentication request is already running"),
            Self::SessionChanged => out.write_str("The session has changed"),
            Self::AuthenticationRequired => out.write_str("Sign-in is required"),
            Self::Forbidden => out.write_str("The current account lacks permission"),
            Self::Validation => out.write_str("The server rejected the request"),
            Self::Conflict => out.write_str("The server reported a conflict"),
            Self::Network => out.write_str("The server connection failed"),
            Self::Redirect => out.write_str("The server returned an unexpected redirect"),
            Self::Protocol => out.write_str("The server response did not match the API contract"),
            Self::Http(status) => write!(out, "The server returned HTTP {status}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// A failure observed before admission cannot have changed server state.
/// After transmission only the owning endpoint's contract can settle it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    NotSent,
    MaybeSent,
    Response(u16),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CatalogFieldError {
    Required,
    MaximumLength,
    InvalidCharacter,
    InvalidValue,
    Duplicate,
}

pub type ProductFieldError = CatalogFieldError;

/// Product forms retain bounded names and reasons from the pinned envelope.
/// Host message text and arbitrary field paths never reach the UI.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProductFieldErrors {
    pub code: Option<ProductFieldError>,
    pub name: Option<ProductFieldError>,
    pub unit: Option<ProductFieldError>,
    pub is_active: Option<ProductFieldError>,
}

impl ProductFieldErrors {
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CatalogFieldErrors {
    pub code: Option<CatalogFieldError>,
    pub name: Option<CatalogFieldError>,
    pub unit: Option<CatalogFieldError>,
    pub address: Option<CatalogFieldError>,
    pub phone: Option<CatalogFieldError>,
    pub tax_code: Option<CatalogFieldError>,
    pub is_active: Option<CatalogFieldError>,
}

impl CatalogFieldErrors {
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    fn from_host(status: u16, error: &ApiError) -> Self {
        use CatalogFieldError::{
            Duplicate, InvalidCharacter, InvalidValue, MaximumLength, Required,
        };

        let mut fields = Self::default();
        for detail in &error.details {
            let target = match detail.field.as_deref() {
                Some("code") => &mut fields.code,
                Some("name") => &mut fields.name,
                Some("unit") => &mut fields.unit,
                Some("address") => &mut fields.address,
                Some("phone") => &mut fields.phone,
                Some("taxCode") => &mut fields.tax_code,
                Some("isActive") => &mut fields.is_active,
                _ => continue,
            };
            let reason = match (status, error.code.as_str(), detail.code.as_str()) {
                (400, "ValidationError", "Validation.Required") => Required,
                (400, "ValidationError", "Validation.MaximumLength") => MaximumLength,
                (400, "ValidationError", "Validation.InvalidCharacter") => InvalidCharacter,
                (400, "ValidationError", "Validation.InvalidValue") => InvalidValue,
                (409, "Product.DuplicateCode", "Product.DuplicateCode")
                | (409, "Warehouse.DuplicateCode", "Warehouse.DuplicateCode")
                | (409, "Customer.DuplicateCode", "Customer.DuplicateCode")
                    if detail.field.as_deref() == Some("code") =>
                {
                    Duplicate
                }
                _ => continue,
            };
            target.get_or_insert(reason);
        }
        fields
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestFailure {
    pub error: ClientError,
    pub delivery: Delivery,
    host_code: Option<&'static str>,
    catalog_fields: CatalogFieldErrors,
}

impl RequestFailure {
    pub(crate) fn new(error: ClientError, delivery: Delivery) -> Self {
        Self {
            error,
            delivery,
            host_code: None,
            catalog_fields: CatalogFieldErrors::default(),
        }
    }

    /// Contract codes used to distinguish absences, stale epochs and original
    /// results. Unknown server text is neither stored nor used as UI copy.
    pub fn host_code(self) -> Option<&'static str> {
        self.host_code
    }

    pub fn product_fields(self) -> ProductFieldErrors {
        ProductFieldErrors {
            code: self.catalog_fields.code,
            name: self.catalog_fields.name,
            unit: self.catalog_fields.unit,
            is_active: self.catalog_fields.is_active,
        }
    }

    pub fn catalog_fields(self) -> CatalogFieldErrors {
        self.catalog_fields
    }

    fn with_host_code(mut self, code: &str) -> Self {
        self.host_code = [
            "NotFound",
            "ValidationError",
            "Auth.Unauthorized",
            "Auth.InvalidCredentials",
            "Auth.Forbidden",
            "Auth.RateLimited",
            "Deployment.EpochMismatch",
            "Idempotency.KeyConflict",
            "Idempotency.FingerprintMismatch",
            "Operation.NotObserved",
            "Operation.ResultExpired",
            "Operation.ResultUnavailable",
            "Operation.Unavailable",
            "GoodsReceipt.ConcurrencyConflict",
            "GoodsReceipt.AlreadyPosted",
            "GoodsReceipt.NotFound",
            "SalesReceipt.ConcurrencyConflict",
            "SalesReceipt.AlreadyPosted",
            "SalesReceipt.NotFound",
            "Product.DuplicateCode",
            "Product.NotFound",
            "Warehouse.DuplicateCode",
            "Warehouse.NotFound",
            "Customer.DuplicateCode",
            "Customer.NotFound",
        ]
        .into_iter()
        .find(|known| *known == code);
        self
    }
}

impl fmt::Display for RequestFailure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(out)
    }
}

impl std::error::Error for RequestFailure {}

pub(crate) enum Credentials {
    Auth(Option<HeaderValue>),
    Bearer(HeaderValue),
}

#[derive(Clone)]
pub(crate) struct Transport {
    origin: String,
    client: Client,
}

impl Transport {
    pub(crate) fn new(origin: &str, builder: ClientBuilder) -> Result<Self, ClientError> {
        let parsed = Url::parse(origin).map_err(|_| ClientError::Configuration)?;
        if parsed.scheme() != "https" || parsed.origin().ascii_serialization() != origin {
            return Err(ClientError::Configuration);
        }
        let client = builder
            .tls_backend_native()
            .https_only(true)
            .redirect(redirect::Policy::none())
            .retry(retry::never())
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| ClientError::Configuration)?;
        Ok(Self {
            origin: origin.to_owned(),
            client,
        })
    }

    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }

    fn url(&self, route: &str) -> Result<Url, ClientError> {
        let path = route.split_once('?').map_or(route, |(path, _)| path);
        // Canonical API path segments use ASCII property names/numeric IDs/UUIDs.
        // Query values may use URL escapes. URL's normalization must never
        // move credentials to a different path or origin.
        if !path.starts_with("/api/")
            || route.contains(['\\', '#'])
            || route
                .bytes()
                .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
            || !path
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_'))
            || path.contains("//")
            || path.ends_with('/')
        {
            return Err(ClientError::Validation);
        }
        let url =
            Url::parse(&format!("{}{route}", self.origin)).map_err(|_| ClientError::Validation)?;
        if url.origin().ascii_serialization() != self.origin || url.path() != path {
            return Err(ClientError::Validation);
        }
        Ok(url)
    }

    pub(crate) async fn request(
        &self,
        method: Method,
        route: &str,
        credentials: Credentials,
        body: Option<Vec<u8>>,
        additional_headers: HeaderMap,
    ) -> Result<Reply, RequestFailure> {
        let local = |error| RequestFailure::new(error, Delivery::NotSent);
        let url = self.url(route).map_err(local)?;
        let auth_endpoint = matches!(
            url.path().to_ascii_lowercase().as_str(),
            "/api/v1/auth/login" | "/api/v1/auth/refresh" | "/api/v1/auth/logout"
        );
        // The API callers may add operation identity or correlation. Managed
        // headers have exactly one owner and cannot be supplied by a caller.
        if additional_headers.keys().any(|name| {
            !matches!(
                name.as_str(),
                "x-correlation-id"
                    | "idempotency-key"
                    | "x-mydmsvn-deployment-epoch"
                    | "x-mydmsvn-operation-fingerprint"
                    | "x-mydmsvn-operation-kind"
                    | "x-mydmsvn-operation-target-id"
                    | "x-mydmsvn-resend-receipt"
            )
        }) {
            return Err(local(ClientError::Validation));
        }
        let auth_post = auth_endpoint && method == Method::POST && url.query().is_none();
        let safe = method == Method::GET || method == Method::HEAD;
        let mut request = self.client.request(method, url).headers(additional_headers);
        if !safe {
            request = request.header(header::ORIGIN, &self.origin);
        }
        request = match credentials {
            Credentials::Auth(cookie) if auth_post => {
                let request = request.header("X-Requested-With", "XMLHttpRequest");
                if let Some(cookie) = cookie {
                    request.header(header::COOKIE, cookie)
                } else {
                    request
                }
            }
            Credentials::Bearer(token) if !auth_endpoint => {
                request.header(header::AUTHORIZATION, token)
            }
            _ => return Err(local(ClientError::Validation)),
        };
        if let Some(body) = body {
            if body.len() > MAX_REQUEST_BODY {
                return Err(local(ClientError::Validation));
            }
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        let request = request
            .build()
            .map_err(|_| local(ClientError::Validation))?;
        let mut response = self
            .client
            .execute(request)
            .await
            .map_err(|_| RequestFailure::new(ClientError::Network, Delivery::MaybeSent))?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let received = |error| RequestFailure::new(error, Delivery::Response(status));
        if (300..400).contains(&status) {
            return Err(received(ClientError::Redirect));
        }
        let limit = if auth_endpoint || status != 200 {
            MAX_AUTH_OR_ERROR_BODY
        } else {
            MAX_BUSINESS_RESPONSE_BODY
        };
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| received(ClientError::Network))?
        {
            if chunk.len() > limit - body.len() {
                return Err(received(ClientError::Protocol));
            }
            body.extend_from_slice(&chunk);
        }
        let body = String::from_utf8(body).map_err(|_| received(ClientError::Protocol))?;
        Ok(Reply {
            status,
            headers,
            body,
        })
    }
}

pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) headers: HeaderMap,
    body: String,
}

impl Reply {
    pub(crate) fn object<T: DeserializeOwned>(&self) -> Result<T, RequestFailure> {
        self.decode(decode_success)
    }

    pub(crate) fn list<T: DeserializeOwned>(&self) -> Result<Vec<T>, RequestFailure> {
        self.decode(decode_list)
    }

    pub(crate) fn decode<T>(
        &self,
        decode: impl FnOnce(&str) -> serde_json::Result<T>,
    ) -> Result<T, RequestFailure> {
        let received = |error| RequestFailure::new(error, Delivery::Response(self.status));
        if self.status == 200 {
            return decode(&self.body).map_err(|_| received(ClientError::Protocol));
        }
        let failure =
            decode_object::<Failure>(&self.body).map_err(|_| received(ClientError::Protocol))?;
        let error = match (self.status, failure.error.code.as_str()) {
            (401, "Auth.Unauthorized" | "Auth.InvalidCredentials") => {
                ClientError::AuthenticationRequired
            }
            (403, _) => ClientError::Forbidden,
            (400 | 413, _) => ClientError::Validation,
            (409, _) => ClientError::Conflict,
            (status, _) => ClientError::Http(status),
        };
        let mut classified = received(error).with_host_code(&failure.error.code);
        classified.catalog_fields = CatalogFieldErrors::from_host(self.status, &failure.error);
        Err(classified)
    }
}
