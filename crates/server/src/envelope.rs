use axum::Json;
use axum::body::{Bytes, to_bytes};
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE, IF_MATCH};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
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
    headers: Vec<(HeaderName, HeaderValue)>,
}

impl<T: Serialize> ApiCreated<T> {
    pub fn new(data: T) -> Self {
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

impl<T: Serialize> IntoResponse for ApiCreated<T> {
    fn into_response(self) -> Response {
        render_envelope(StatusCode::CREATED, self.data, self.tenant_id, self.headers)
    }
}

/// HTTP 202 Accepted JSON response wrapped in [`ApiSuccessEnvelope`].
pub struct ApiAccepted<T> {
    data: T,
    tenant_id: Option<String>,
}

impl<T: Serialize> ApiAccepted<T> {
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

impl<T: Serialize> IntoResponse for ApiAccepted<T> {
    fn into_response(self) -> Response {
        render_envelope(StatusCode::ACCEPTED, self.data, self.tenant_id, Vec::new())
    }
}

/// HTTP 200 OK or 202 Accepted JSON response wrapped in [`ApiSuccessEnvelope`].
pub struct ApiOkOrAccepted<T> {
    status: StatusCode,
    data: T,
    tenant_id: Option<String>,
}

impl<T: Serialize> ApiOkOrAccepted<T> {
    pub fn ok(data: T) -> Self {
        Self {
            status: StatusCode::OK,
            data,
            tenant_id: None,
        }
    }

    pub fn accepted(data: T) -> Self {
        Self {
            status: StatusCode::ACCEPTED,
            data,
            tenant_id: None,
        }
    }

    pub fn with_tenant(mut self, tenant: impl Into<String>) -> Self {
        self.tenant_id = Some(tenant.into());
        self
    }
}

impl<T: Serialize> IntoResponse for ApiOkOrAccepted<T> {
    fn into_response(self) -> Response {
        render_envelope(self.status, self.data, self.tenant_id, Vec::new())
    }
}

/// HTTP 200 OK or 201 Created JSON response wrapped in [`ApiSuccessEnvelope`].
pub struct ApiOkOrCreated<T> {
    status: StatusCode,
    data: T,
    tenant_id: Option<String>,
}

impl<T: Serialize> ApiOkOrCreated<T> {
    pub fn ok(data: T) -> Self {
        Self {
            status: StatusCode::OK,
            data,
            tenant_id: None,
        }
    }

    pub fn created(data: T) -> Self {
        Self {
            status: StatusCode::CREATED,
            data,
            tenant_id: None,
        }
    }
}

impl<T: Serialize> IntoResponse for ApiOkOrCreated<T> {
    fn into_response(self) -> Response {
        render_envelope(self.status, self.data, self.tenant_id, Vec::new())
    }
}

/// HTTP 200 response that returns either a JSON envelope or a binary file attachment.
pub enum ApiOkOrBinary<T> {
    Json(ApiOk<T>),
    Binary(BinaryReply),
}

impl<T: Serialize> IntoResponse for ApiOkOrBinary<T> {
    fn into_response(self) -> Response {
        match self {
            Self::Json(ok) => ok.into_response(),
            Self::Binary(bin) => bin.into_response(),
        }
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
    pub inline: bool,
    pub extra_headers: Vec<(HeaderName, HeaderValue)>,
}

impl BinaryReply {
    pub fn new(
        content_type: impl Into<String>,
        filename: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Self {
        Self {
            content_type: content_type.into(),
            filename: filename.into(),
            bytes,
            inline: false,
            extra_headers: Vec::new(),
        }
    }

    pub fn inline(mut self) -> Self {
        self.inline = true;
        self
    }

    pub fn with_header(mut self, name: HeaderName, value: &str) -> Self {
        if let Ok(val) = HeaderValue::from_str(value) {
            self.extra_headers.push((name, val));
        }
        self
    }
}

impl IntoResponse for BinaryReply {
    fn into_response(self) -> Response {
        let mut resp = (StatusCode::OK, self.bytes).into_response();
        let headers = resp.headers_mut();
        if let Ok(ct) = HeaderValue::from_str(&self.content_type) {
            headers.insert(CONTENT_TYPE, ct);
        }
        let safe_name = self.filename.replace('"', "");
        let disposition = if self.inline { "inline" } else { "attachment" };
        if let Ok(cd) = HeaderValue::from_str(&format!("{disposition}; filename=\"{safe_name}\"")) {
            headers.insert(CONTENT_DISPOSITION, cd);
        }
        headers.insert(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        for (name, val) in self.extra_headers {
            headers.insert(name, val);
        }
        resp
    }
}

/// Pass-through HTTP response for protocol endpoints (e.g. OData v4 JSON/EDMX XML).
pub struct RawReply(pub Response);

impl IntoResponse for RawReply {
    fn into_response(self) -> Response {
        self.0
    }
}

/// Server-Sent Events (`text/event-stream`) streaming reply.
pub struct SseReply(pub Response);

impl IntoResponse for SseReply {
    fn into_response(self) -> Response {
        self.0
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

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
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

    pub fn custom(
        status: StatusCode,
        code: &'static str,
        message: impl Into<String>,
        details: Option<JsonValue>,
    ) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details,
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
pub type ApiAcceptedResult<T> = Result<ApiAccepted<T>, ApiError>;
pub type ApiOkOrAcceptedResult<T> = Result<ApiOkOrAccepted<T>, ApiError>;
pub type ApiOkOrCreatedResult<T> = Result<ApiOkOrCreated<T>, ApiError>;
pub type ApiOkOrBinaryResult<T> = Result<ApiOkOrBinary<T>, ApiError>;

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

#[derive(Debug, Default, serde::Deserialize)]
struct ExpectedVersionQuery {
    #[serde(default)]
    expected_version: Option<u64>,
}

/// Optional optimistic concurrency version extracted from `?expected_version=` or `If-Match`.
pub struct VersionSpec(pub Option<u64>);

impl<S: Send + Sync> FromRequestParts<S> for VersionSpec {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let query_ver = Query::<ExpectedVersionQuery>::from_request_parts(parts, state)
            .await
            .map(|Query(q)| q.expected_version)
            .map_err(|err: QueryRejection| ApiError::validation(err.body_text()))?;
        let header_ver = parts
            .headers
            .get(IF_MATCH)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .map(|raw| raw.strip_prefix("W/").unwrap_or(raw).trim_matches('"').trim())
            .and_then(|s| s.parse::<u64>().ok());
        Ok(VersionSpec(query_ver.or(header_ver)))
    }
}

const MAX_RAW_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Raw HTTP body with request headers for binary uploads, multipart forms, and signed webhooks.
pub struct RawBody {
    pub headers: HeaderMap,
    pub bytes: Bytes,
}

impl RawBody {
    pub fn content_type(&self) -> &str {
        self.headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }

    pub fn accept(&self) -> &str {
        self.headers
            .get(axum::http::header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }

    /// Converts HTTP headers into a lowercased header map for webhook verification.
    pub fn webhook_headers(&self) -> bomcad_integrations::service::WebhookHeaders {
        let mut map = std::collections::BTreeMap::new();
        for (name, val) in &self.headers {
            if let Ok(s) = val.to_str() {
                map.insert(name.as_str().to_ascii_lowercase(), s.to_string());
            }
        }
        bomcad_integrations::service::WebhookHeaders(map)
    }

    /// Extracts the first file part payload from a `multipart/form-data` body.
    pub fn multipart_file_bytes(&self) -> Result<Vec<u8>, ApiError> {
        let ct = self.content_type();
        let boundary = ct
            .split(';')
            .find_map(|seg| {
                let s = seg.trim();
                s.strip_prefix("boundary=")
                    .or_else(|| s.strip_prefix("BOUNDARY="))
                    .map(|v| v.trim().trim_matches('"').to_string())
            })
            .filter(|b| !b.is_empty())
            .ok_or_else(|| {
                ApiError::validation("multipart/form-data request missing boundary parameter")
            })?;

        let delim = format!("--{boundary}").into_bytes();
        let raw = self.bytes.as_ref();
        let mut cursor = 0usize;
        while let Some(pos) = find_subslice(&raw[cursor..], &delim) {
            let part_start = cursor + pos + delim.len();
            if raw.get(part_start..part_start + 2) == Some(b"--") {
                break;
            }
            let after_delim = if raw.get(part_start..part_start + 2) == Some(b"\r\n") {
                part_start + 2
            } else if raw.get(part_start..part_start + 1) == Some(b"\n") {
                part_start + 1
            } else {
                part_start
            };
            let next_pos = find_subslice(&raw[after_delim..], &delim)
                .map(|p| after_delim + p)
                .unwrap_or(raw.len());
            let part = &raw[after_delim..next_pos];

            let (hdr_end, sep_len) = if let Some(p) = find_subslice(part, b"\r\n\r\n") {
                (p, 4)
            } else if let Some(p) = find_subslice(part, b"\n\n") {
                (p, 2)
            } else {
                cursor = next_pos;
                continue;
            };
            let mut payload = &part[hdr_end + sep_len..];
            if payload.ends_with(b"\r\n") {
                payload = &payload[..payload.len() - 2];
            } else if payload.ends_with(b"\n") {
                payload = &payload[..payload.len() - 1];
            }
            let headers_str = String::from_utf8_lossy(&part[..hdr_end]).to_ascii_lowercase();
            if headers_str.contains("filename=")
                || headers_str.contains("name=\"file\"")
                || headers_str.contains("name=\"backup\"")
                || headers_str.contains("name=\"archive\"")
            {
                return Ok(payload.to_vec());
            }
            cursor = next_pos;
        }
        Err(ApiError::validation(
            "multipart/form-data upload did not contain a file part",
        ))
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

impl<S: Send + Sync> FromRequest<S> for RawBody {
    type Rejection = ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let (parts, body) = req.into_parts();
        let bytes = to_bytes(body, MAX_RAW_BODY_BYTES)
            .await
            .map_err(|e| ApiError::validation(format!("failed reading request body: {e}")))?;
        Ok(RawBody {
            headers: parts.headers,
            bytes,
        })
    }
}

/// Raw URI query string extractor for protocol endpoints such as OData v4.
pub struct RawQuery(pub String);

impl<S: Send + Sync> FromRequestParts<S> for RawQuery {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(RawQuery(parts.uri.query().unwrap_or("").to_string()))
    }
}
