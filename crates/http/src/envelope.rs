use axum::Json;
use axum::body::to_bytes;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::request::Parts;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use bomcad_erp_core::ErpError;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value as JsonValue;

pub const HEADER_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// Metadata included on canonical JSON success envelopes.
#[derive(Debug, Clone, Serialize)]
pub struct ResponseMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    pub server_time: DateTime<Utc>,
}

/// Canonical JSON success wrapper returned by JSON endpoints.
#[derive(Debug, Clone, Serialize)]
pub struct ApiSuccessEnvelope<T> {
    pub ok: bool,
    pub data: T,
    pub meta: ResponseMeta,
}

/// Canonical JSON error body returned by all 4xx and 5xx endpoints.
#[derive(Debug, Clone, Serialize)]
pub struct ApiErrorBody {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<JsonValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub retryable: bool,
}

/// Canonical JSON error wrapper.
#[derive(Debug, Clone, Serialize)]
pub struct ApiErrorEnvelope {
    pub ok: bool,
    pub error: ApiErrorBody,
}

/// HTTP 200 JSON success response wrapped in [`ApiSuccessEnvelope`].
pub struct ApiOk<T> {
    data: T,
    tenant_id: Option<String>,
    headers: Vec<(HeaderName, HeaderValue)>,
}

impl<T: Serialize> ApiOk<T> {
    pub fn ok(data: T) -> Self {
        Self {
            data,
            tenant_id: None,
            headers: Vec::new(),
        }
    }

    pub fn with_tenant(mut self, tenant: impl Into<String>) -> Self {
        self.tenant_id = Some(tenant.into());
        self
    }

    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.push((name, value));
        self
    }
}

impl<T: Serialize> IntoResponse for ApiOk<T> {
    fn into_response(self) -> Response {
        render_envelope(StatusCode::OK, self.data, self.tenant_id, self.headers)
    }
}

/// HTTP 201 Created JSON response wrapped in [`ApiSuccessEnvelope`].
pub struct ApiCreated<T> {
    data: T,
    tenant_id: Option<String>,
}

impl<T: Serialize> ApiCreated<T> {
    pub fn new(data: T) -> Self {
        Self {
            data,
            tenant_id: None,
        }
    }

    pub fn with_tenant(mut self, tenant: impl Into<String>) -> Self {
        self.tenant_id = Some(tenant.into());
        self
    }
}

impl<T: Serialize> IntoResponse for ApiCreated<T> {
    fn into_response(self) -> Response {
        render_envelope(StatusCode::CREATED, self.data, self.tenant_id, Vec::new())
    }
}

fn render_envelope<T: Serialize>(
    status: StatusCode,
    data: T,
    tenant_id: Option<String>,
    headers: Vec<(HeaderName, HeaderValue)>,
) -> Response {
    let envelope = ApiSuccessEnvelope {
        ok: true,
        data,
        meta: ResponseMeta {
            request_id: crate::current_request_id(),
            tenant_id,
            server_time: Utc::now(),
        },
    };
    let mut resp = (status, Json(envelope)).into_response();
    for (name, value) in headers {
        resp.headers_mut().append(name, value);
    }
    resp
}

/// Raw `application/json` response returned without wrapping in [`ApiSuccessEnvelope`].
pub struct RawJson<T>(pub T);

impl<T: Serialize> IntoResponse for RawJson<T> {
    fn into_response(self) -> Response {
        (StatusCode::OK, Json(self.0)).into_response()
    }
}

/// Binary file response with strict MIME sniffing protection.
pub struct BinaryReply {
    pub content_type: String,
    pub filename: String,
    pub bytes: Vec<u8>,
}

impl IntoResponse for BinaryReply {
    fn into_response(self) -> Response {
        let mut resp = (StatusCode::OK, self.bytes).into_response();
        let headers = resp.headers_mut();
        if let Ok(ct) = HeaderValue::from_str(&self.content_type) {
            headers.insert(CONTENT_TYPE, ct);
        }
        let safe_name = self.filename.replace('"', "");
        if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{safe_name}\"")) {
            headers.insert(CONTENT_DISPOSITION, cd);
        }
        headers.insert(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        resp
    }
}

/// Structured HTTP error mapped to a canonical `{ "ok": false, "error": ... }` JSON response.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub details: Option<JsonValue>,
    pub retryable: bool,
}

impl ApiError {
    pub fn unauthenticated(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "UNAUTHENTICATED",
            message: message.into(),
            details: None,
            retryable: false,
        }
    }

    pub fn invalid_credentials(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "INVALID_CREDENTIALS",
            message: message.into(),
            details: None,
            retryable: false,
        }
    }

    pub fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code,
            message: message.into(),
            details: None,
            retryable: false,
        }
    }

    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code,
            message: message.into(),
            details: None,
            retryable: false,
        }
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "VALIDATION_ERROR",
            message: message.into(),
            details: None,
            retryable: false,
        }
    }

    pub fn method_not_allowed() -> Self {
        Self {
            status: StatusCode::METHOD_NOT_ALLOWED,
            code: "METHOD_NOT_ALLOWED",
            message: "HTTP method is not allowed on this route".into(),
            details: None,
            retryable: false,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "INTERNAL_ERROR",
            message: message.into(),
            details: None,
            retryable: false,
        }
    }
}

impl From<ErpError> for ApiError {
    fn from(err: ErpError) -> Self {
        match err {
            ErpError::Unauthorized {
                actor,
                permission,
                company,
            } => Self {
                status: StatusCode::FORBIDDEN,
                code: "INSUFFICIENT_PERMISSION",
                message: format!(
                    "actor '{actor}' lacks permission '{permission}' for '{company}'"
                ),
                details: None,
                retryable: false,
            },
            ErpError::NotFound(msg) => Self::not_found("NOT_FOUND", msg),
            ErpError::ConcurrencyConflict {
                aggregate,
                expected,
                actual,
            } => Self {
                status: StatusCode::CONFLICT,
                code: "CONCURRENCY_CONFLICT",
                message: format!(
                    "concurrency conflict on {aggregate}: expected version {expected}, found {actual}"
                ),
                details: Some(serde_json::json!({
                    "aggregate": aggregate,
                    "expected": expected,
                    "actual": actual,
                })),
                retryable: true,
            },
            ErpError::Validation(msg) => Self::validation(msg),
            ErpError::UnbalancedJournal { .. } => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "UNBALANCED_JOURNAL",
                message: err.to_string(),
                details: None,
                retryable: false,
            },
            ErpError::ClosedPeriod { .. } => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "CLOSED_PERIOD",
                message: err.to_string(),
                details: None,
                retryable: false,
            },
            ErpError::CurrencyMismatch { .. }
            | ErpError::InvalidCurrency(_)
            | ErpError::MissingFxRate { .. }
            | ErpError::DimensionMismatch { .. }
            | ErpError::UnknownUnit(_) => Self::validation(err.to_string()),
            ErpError::Storage(_)
            | ErpError::Sqlite(_)
            | ErpError::Io(_)
            | ErpError::Serialization(_) => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code: "STORAGE_ERROR",
                message: "internal storage error".into(),
                details: None,
                retryable: false,
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let envelope = ApiErrorEnvelope {
            ok: false,
            error: ApiErrorBody {
                code: self.code.to_string(),
                message: self.message,
                details: self.details,
                request_id: crate::current_request_id(),
                retryable: self.retryable,
            },
        };
        (self.status, Json(envelope)).into_response()
    }
}

pub type ApiResult<T> = Result<ApiOk<T>, ApiError>;
pub type ApiCreatedResult<T> = Result<ApiCreated<T>, ApiError>;

/// JSON body extractor returning canonical `422 VALIDATION_ERROR` envelopes on parse failure.
pub struct JsonBody<T>(pub T);

impl<S, T> FromRequest<S> for JsonBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(v)| JsonBody(v))
            .map_err(|err: JsonRejection| ApiError::validation(err.body_text()))
    }
}

/// Optional JSON body extractor yielding `T::default()` when the request body is empty.
pub struct OptionalJsonBody<T>(pub T);

const MAX_OPTIONAL_JSON_BYTES: usize = 16 * 1024 * 1024;

impl<S, T> FromRequest<S> for OptionalJsonBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Default,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let bytes = to_bytes(req.into_body(), MAX_OPTIONAL_JSON_BYTES)
            .await
            .map_err(|e| ApiError::validation(format!("failed reading request body: {e}")))?;
        let trimmed = bytes.trim_ascii();
        if trimmed.is_empty() {
            return Ok(OptionalJsonBody(T::default()));
        }
        serde_json::from_slice(trimmed)
            .map(OptionalJsonBody)
            .map_err(|e| ApiError::validation(format!("invalid JSON body: {e}")))
    }
}

/// Query string extractor returning canonical `422 VALIDATION_ERROR` envelopes on parse failure.
pub struct QueryParams<T>(pub T);

impl<S, T> FromRequestParts<S> for QueryParams<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(v)| QueryParams(v))
            .map_err(|err: QueryRejection| ApiError::validation(err.body_text()))
    }
}

/// Path parameter extractor returning canonical `422 VALIDATION_ERROR` envelopes on parse failure.
pub struct PathParams<T>(pub T);

impl<S, T> FromRequestParts<S> for PathParams<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Send,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Path::<T>::from_request_parts(parts, state)
            .await
            .map(|Path(v)| PathParams(v))
            .map_err(|err: PathRejection| ApiError::validation(err.body_text()))
    }
}
