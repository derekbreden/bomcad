use std::collections::{BTreeMap, BTreeSet};

use bomcad_auth::{
    ApiTokenRecord, AuthMethod, GrantMemberInput, GrantMemberOutcome, TenantMemberView,
    UpdateMemberInput,
};
use bomcad_books::{VerificationCheck, WorkspaceVerificationReport};
use bomcad_erp_core::{CapabilityMap, CompanyCode, PlantId, Role};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Map, Value as JsonValue, json};

use crate::caller::SessionCookie;
use crate::envelope::{
    ApiAcceptedResult, ApiCreatedResult, ApiError, ApiOkOrAcceptedResult, ApiOkOrBinaryResult,
    ApiOkOrCreatedResult, ApiResult, BinaryReply, JsonBody, OptionalJsonBody, PathParams,
    QueryParams, RawBody, RawJson, RawQuery, RawReply, SseReply, VersionSpec,
};
use crate::handlers::auth::{
    DeletedReply, LoginRequest, LogoutReply, LoopbackExchangeRequest, MeReply, MembershipView,
    MintTokenRequest, MintedTokenReply, RegisterReply, RegisterRequest, RegisteredUserView,
    SessionReply, TokensListReply, UpdateMeRequest,
};
use crate::handlers::system::{HealthStatus, OpenApiDocument};
use crate::handlers::tenants::{
    CreateTenantRequest, MemberUpdatedReply, MembersListReply, TenantSummaryView, TenantsListReply,
};

/// Registry of named OpenAPI 3.1 component schemas populated directly from Rust handler types.
#[derive(Debug, Default, Clone)]
pub struct SchemaRegistry {
    schemas: BTreeMap<String, JsonValue>,
    in_progress: BTreeSet<String>,
}

impl SchemaRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `name` once and returns its `$ref` pointer.
    pub fn register(
        &mut self,
        name: &'static str,
        build: impl FnOnce(&mut Self) -> JsonValue,
    ) -> JsonValue {
        if !self.schemas.contains_key(name) && self.in_progress.insert(name.to_string()) {
            let def = build(self);
            self.schemas.insert(name.to_string(), def);
            self.in_progress.remove(name);
        }
        json!({ "$ref": format!("#/components/schemas/{name}") })
    }

    pub fn into_map(self) -> Map<String, JsonValue> {
        self.schemas.into_iter().collect()
    }
}

/// One typed query parameter emitted into an OpenAPI operation.
#[derive(Debug, Clone)]
pub struct QueryParamSpec {
    pub name: &'static str,
    pub required: bool,
    pub schema: JsonValue,
}

/// Request body media type, required flag, and JSON Schema extracted from a handler argument.
#[derive(Debug, Clone)]
pub struct RequestBodyContract {
    pub media_type: &'static str,
    pub required: bool,
    pub schema: JsonValue,
}

/// Wire response format derived directly from a handler's Rust return type.
#[derive(Debug, Clone)]
pub enum ResponseContract {
    Envelope {
        status: u16,
        data_schema: JsonValue,
    },
    EnvelopeStatuses {
        statuses: &'static [u16],
        data_schema: JsonValue,
    },
    EnvelopeOrBinary {
        data_schema: JsonValue,
    },
    RawJson {
        status: u16,
        schema: JsonValue,
    },
    Binary,
    EventStream,
}

impl ResponseContract {
    pub fn statuses(&self) -> &[u16] {
        match self {
            Self::Envelope { status, .. } | Self::RawJson { status, .. } => {
                std::slice::from_ref(status)
            }
            Self::EnvelopeStatuses { statuses, .. } => statuses,
            Self::EnvelopeOrBinary { .. } | Self::Binary | Self::EventStream => &[200],
        }
    }
}

/// Complete request/query/response contract extracted at compile time from one handler signature.
#[derive(Debug, Clone)]
pub struct HandlerContract {
    pub request_body: Option<RequestBodyContract>,
    pub query_params: Vec<QueryParamSpec>,
    pub response: ResponseContract,
}

/// Typed OpenAPI 3.1 JSON Schema provider implemented for every request/response DTO.
pub trait ApiSchema {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue;
}

/// Typed OpenAPI query parameter descriptor implemented for every query struct.
pub trait QuerySchema {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec>;
}

/// Typed request-body or query-parameter schema contributed by one handler extractor.
#[derive(Debug, Clone)]
pub enum InputContract {
    Body(RequestBodyContract),
    Query(Vec<QueryParamSpec>),
}

/// Extracts OpenAPI request-body or query-parameter metadata from an Axum handler input argument.
pub trait ContractInput {
    fn describe_input(_reg: &mut SchemaRegistry) -> Option<InputContract> {
        None
    }
}

impl<T: ApiSchema> ContractInput for JsonBody<T> {
    fn describe_input(reg: &mut SchemaRegistry) -> Option<InputContract> {
        Some(InputContract::Body(RequestBodyContract {
            media_type: "application/json",
            required: true,
            schema: T::schema(reg),
        }))
    }
}

impl<T: ApiSchema> ContractInput for OptionalJsonBody<T> {
    fn describe_input(reg: &mut SchemaRegistry) -> Option<InputContract> {
        Some(InputContract::Body(RequestBodyContract {
            media_type: "application/json",
            required: false,
            schema: T::schema(reg),
        }))
    }
}

impl<T: QuerySchema> ContractInput for QueryParams<T> {
    fn describe_input(reg: &mut SchemaRegistry) -> Option<InputContract> {
        Some(InputContract::Query(T::query_params(reg)))
    }
}

impl<T> ContractInput for PathParams<T> {}

impl ContractInput for SessionCookie {}

impl ContractInput for VersionSpec {
    fn describe_input(reg: &mut SchemaRegistry) -> Option<InputContract> {
        Some(InputContract::Query(vec![qparam(
            "expected_version",
            u64::schema(reg),
        )]))
    }
}

impl ContractInput for RawBody {
    fn describe_input(_reg: &mut SchemaRegistry) -> Option<InputContract> {
        Some(InputContract::Body(RequestBodyContract {
            media_type: "application/octet-stream",
            required: true,
            schema: json!({ "type": "string", "format": "binary" }),
        }))
    }
}

impl ContractInput for RawQuery {}

/// Extracts OpenAPI status code and response schema directly from a handler's return type.
pub trait ContractReply {
    fn describe_reply(reg: &mut SchemaRegistry) -> ResponseContract;
}

impl<T: ApiSchema> ContractReply for ApiResult<T> {
    fn describe_reply(reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::Envelope {
            status: 200,
            data_schema: T::schema(reg),
        }
    }
}

impl<T: ApiSchema> ContractReply for ApiCreatedResult<T> {
    fn describe_reply(reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::Envelope {
            status: 201,
            data_schema: T::schema(reg),
        }
    }
}

impl<T: ApiSchema> ContractReply for ApiAcceptedResult<T> {
    fn describe_reply(reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::Envelope {
            status: 202,
            data_schema: T::schema(reg),
        }
    }
}

impl<T: ApiSchema> ContractReply for ApiOkOrAcceptedResult<T> {
    fn describe_reply(reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::EnvelopeStatuses {
            statuses: &[200, 202],
            data_schema: T::schema(reg),
        }
    }
}

impl<T: ApiSchema> ContractReply for ApiOkOrCreatedResult<T> {
    fn describe_reply(reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::EnvelopeStatuses {
            statuses: &[200, 201],
            data_schema: T::schema(reg),
        }
    }
}

impl<T: ApiSchema> ContractReply for ApiOkOrBinaryResult<T> {
    fn describe_reply(reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::EnvelopeOrBinary {
            data_schema: T::schema(reg),
        }
    }
}

impl ContractReply for Result<BinaryReply, ApiError> {
    fn describe_reply(_reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::Binary
    }
}

impl ContractReply for Result<RawReply, ApiError> {
    fn describe_reply(_reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::Binary
    }
}

impl ContractReply for Result<SseReply, ApiError> {
    fn describe_reply(_reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::EventStream
    }
}

impl<T: ApiSchema> ContractReply for RawJson<T> {
    fn describe_reply(reg: &mut SchemaRegistry) -> ResponseContract {
        ResponseContract::RawJson {
            status: 200,
            schema: T::schema(reg),
        }
    }
}

// ---------------------------------------------------------------- Schema helpers & macros

pub(crate) fn object_schema(props: Vec<(&str, JsonValue, bool)>) -> JsonValue {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for (name, schema, is_required) in props {
        properties.insert(name.to_string(), schema);
        if is_required {
            required.push(JsonValue::String(name.to_string()));
        }
    }
    let mut obj = Map::new();
    obj.insert("type".into(), json!("object"));
    obj.insert("properties".into(), JsonValue::Object(properties));
    if !required.is_empty() {
        obj.insert("required".into(), JsonValue::Array(required));
    }
    JsonValue::Object(obj)
}

pub(crate) fn string_enum(values: &[&str]) -> JsonValue {
    json!({ "type": "string", "enum": values })
}

pub(crate) fn qparam(name: &'static str, schema: JsonValue) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema,
    }
}

pub(crate) fn qp_str(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    qparam(name, String::schema(reg))
}

pub(crate) fn qp_str_req(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: true,
        schema: String::schema(reg),
    }
}

pub(crate) fn qp_bool(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    qparam(name, bool::schema(reg))
}

pub(crate) fn qp_usize(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    qparam(name, usize::schema(reg))
}

pub(crate) fn qp_i32(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    qparam(name, i32::schema(reg))
}

pub(crate) fn qp_u32(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    qparam(name, u32::schema(reg))
}

pub(crate) fn qp_f64(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    qparam(name, f64::schema(reg))
}

macro_rules! impl_enum_schema {
    ($ty:ty, $name:literal, [$($val:literal),+ $(,)?]) => {
        impl $crate::schema::ApiSchema for $ty {
            fn schema(reg: &mut $crate::schema::SchemaRegistry) -> serde_json::Value {
                reg.register($name, |_| $crate::schema::string_enum(&[$($val),+]))
            }
        }
    };
}

macro_rules! impl_object_schema {
    ($ty:ty, $name:literal, { $($field:literal : $fty:ty $(=> $req:tt)?),* $(,)? }) => {
        impl $crate::schema::ApiSchema for $ty {
            fn schema(reg: &mut $crate::schema::SchemaRegistry) -> serde_json::Value {
                reg.register($name, |r| {
                    $crate::schema::object_schema(vec![
                        $(
                            (
                                $field,
                                <$fty as $crate::schema::ApiSchema>::schema(r),
                                $crate::schema::impl_field_required!($($req)?),
                            ),
                        )*
                    ])
                })
            }
        }
    };
}

macro_rules! impl_field_required {
    (opt) => {
        false
    };
    () => {
        true
    };
}

pub(crate) use {impl_enum_schema, impl_field_required, impl_object_schema};

// ---------------------------------------------------------------- Primitive & container schemas

impl ApiSchema for String {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "string" })
    }
}

impl ApiSchema for bool {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "boolean" })
    }
}

impl ApiSchema for u32 {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "integer", "format": "uint32", "minimum": 0 })
    }
}

impl ApiSchema for u64 {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "integer", "format": "uint64", "minimum": 0 })
    }
}

impl ApiSchema for usize {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "integer", "minimum": 0 })
    }
}

impl ApiSchema for i32 {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "integer", "format": "int32" })
    }
}

impl ApiSchema for i64 {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "integer", "format": "int64" })
    }
}

impl ApiSchema for Decimal {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "oneOf": [{ "type": "string" }, { "type": "number" }] })
    }
}

impl ApiSchema for f64 {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "number", "format": "double" })
    }
}

impl ApiSchema for DateTime<Utc> {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "string", "format": "date-time" })
    }
}

impl ApiSchema for NaiveDate {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "string", "format": "date" })
    }
}

impl ApiSchema for JsonValue {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({})
    }
}

impl ApiSchema for CompanyCode {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "string" })
    }
}

impl ApiSchema for PlantId {
    fn schema(_reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "string" })
    }
}

impl<T: ApiSchema> ApiSchema for Vec<T> {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "array", "items": T::schema(reg) })
    }
}

impl<T: ApiSchema, const N: usize> ApiSchema for [T; N] {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "array", "items": T::schema(reg), "minItems": N, "maxItems": N })
    }
}

impl<T: ApiSchema> ApiSchema for Option<T> {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "anyOf": [T::schema(reg), { "type": "null" }] })
    }
}

impl<T: ApiSchema> ApiSchema for BTreeMap<String, T> {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        json!({ "type": "object", "additionalProperties": T::schema(reg) })
    }
}

// ---------------------------------------------------------------- Core / Auth / Tenant schemas

impl_enum_schema!(Role, "Role", [
    "admin", "engineer", "buyer", "planner", "warehouse_operator", "shop_floor_operator",
    "sales_rep", "cashier", "accountant", "quality_inspector", "auditor", "agent"
]);

impl_enum_schema!(AuthMethod, "AuthMethod", [
    "session_cookie", "loopback_token", "api_token", "agent_token", "jwt_bearer"
]);

impl ApiSchema for CapabilityMap {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CapabilityMap", |_| {
            let flags = [
                "is_admin", "is_agent", "can_read_all", "can_write_draft",
                "can_edit_engineering_master", "can_edit_planning_params",
                "can_manage_procurement", "can_manage_finance_master", "can_manage_quality",
                "can_post_stock", "can_adjust_stock", "can_release_production", "can_approve_po", "can_approve_eco",
                "can_review_eco", "can_write_sales", "can_configure_quote", "can_post_invoice",
                "can_collect_payment", "can_override_price", "can_post_journal", "can_close_period",
                "can_export_financials",
                "can_download_backup", "can_restore_backup", "can_manage_members",
                "can_manage_agents", "can_manage_credit_and_blocks", "can_create_draft_po",
                "can_create_requisition",
            ];
            object_schema(
                flags
                    .into_iter()
                    .map(|name| (name, json!({ "type": "boolean" }), true))
                    .collect(),
            )
        })
    }
}

impl_object_schema!(ApiTokenRecord, "ApiTokenRecord", {
    "token_id": String,
    "user_id": String,
    "tenant_slug": String,
    "label": String,
    "roles": Vec<Role>,
    "allowed_companies": Vec<CompanyCode>,
    "allowed_plants": Vec<PlantId>,
    "is_agent": bool,
    "expires_at": Option<DateTime<Utc>> => opt,
    "revoked": bool,
    "created_at": DateTime<Utc>,
});

impl_object_schema!(HealthStatus, "HealthStatus", {
    "status": String,
    "version": String,
    "auth_mode": String,
    "storage_backend": String,
    "loopback_enabled": bool,
    "needs_setup": bool,
});

impl ApiSchema for OpenApiDocument {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("OpenApiDocument", |r| {
            object_schema(vec![
                ("openapi", String::schema(r), true),
                ("info", json!({ "type": "object" }), true),
                ("components", json!({ "type": "object" }), true),
                ("paths", json!({ "type": "object" }), true),
                (
                    "x-wildcard-mounts",
                    json!({ "type": "array", "items": { "type": "object" } }),
                    false,
                ),
            ])
        })
    }
}

impl_object_schema!(RegisterRequest, "RegisterRequest", {
    "email": String,
    "display_name": String,
    "password": String,
});

impl_object_schema!(RegisteredUserView, "RegisteredUserView", {
    "user_id": String,
    "email": String,
    "display_name": String,
});

impl_object_schema!(RegisterReply, "RegisterReply", {
    "user": RegisteredUserView,
    "tenants": Vec<String>,
    "expires_at": DateTime<Utc>,
});

impl_object_schema!(LoginRequest, "LoginRequest", {
    "email": String,
    "password": String,
});

impl_object_schema!(LoopbackExchangeRequest, "LoopbackExchangeRequest", {
    "token": String,
});

impl_object_schema!(UpdateMeRequest, "UpdateMeRequest", {
    "display_name": String,
});

impl_object_schema!(SessionReply, "SessionReply", {
    "user": RegisteredUserView,
    "user_id": String,
    "tenants": Vec<String>,
    "expires_at": DateTime<Utc>,
});

impl_object_schema!(LogoutReply, "LogoutReply", {
    "revoked": bool,
});

impl_object_schema!(MembershipView, "MembershipView", {
    "user_id": String,
    "tenant_slug": String,
    "roles": Vec<Role>,
    "allowed_companies": Vec<CompanyCode>,
    "allowed_plants": Vec<PlantId>,
    "effective_permissions": Vec<String>,
    "capabilities": CapabilityMap,
});

impl_object_schema!(MeReply, "MeReply", {
    "user": RegisteredUserView,
    "user_id": String,
    "email": String,
    "display_name": String,
    "auth_method": AuthMethod,
    "auth_mode": String,
    "is_agent": bool,
    "is_local_owner": bool,
    "tenants": Vec<String>,
    "memberships": Vec<MembershipView>,
    "default_capabilities": CapabilityMap,
});

impl_object_schema!(TokensListReply, "TokensListReply", {
    "tokens": Vec<ApiTokenRecord>,
});

impl_object_schema!(MintTokenRequest, "MintTokenRequest", {
    "label": String,
    "is_agent": bool => opt,
    "roles": Vec<Role> => opt,
    "allowed_companies": Vec<CompanyCode> => opt,
    "allowed_plants": Vec<PlantId> => opt,
    "expires_at": Option<DateTime<Utc>> => opt,
    "expires_in_days": Option<i64> => opt,
});

impl_object_schema!(MintedTokenReply, "MintedTokenReply", {
    "token": String,
    "record": ApiTokenRecord,
});

impl_object_schema!(DeletedReply, "DeletedReply", {
    "deleted": bool,
});

impl_object_schema!(CreateTenantRequest, "CreateTenantRequest", {
    "slug": String,
    "legal_name": Option<String> => opt,
    "company_code": Option<String> => opt,
    "business_profile": Option<String> => opt,
    "industry": Option<String> => opt,
    "accounting_basis": Option<String> => opt,
    "currency": Option<String> => opt,
    "fiscal_year_start_month": Option<u32> => opt,
    "country_iso2": Option<String> => opt,
    "allowed_companies": Vec<CompanyCode> => opt,
    "allowed_plants": Vec<PlantId> => opt,
});

impl_object_schema!(TenantSummaryView, "TenantSummaryView", {
    "slug": String,
    "legal_name": Option<String> => opt,
    "business_profile": Option<String> => opt,
    "accounting_basis": String,
    "default_area": String,
    "has_hana_sandbox": bool,
    "schema_version": u32,
    "last_seq": u64,
    "event_count": u64,
    "companies": Vec<CompanyCode>,
    "wal_mode": bool,
    "reader_pool_size": usize,
});

impl_object_schema!(TenantsListReply, "TenantsListReply", {
    "tenants": Vec<TenantSummaryView>,
});

impl_object_schema!(GrantMemberInput, "GrantMemberRequest", {
    "user_id": Option<String> => opt,
    "email": Option<String> => opt,
    "display_name": Option<String> => opt,
    "password": Option<String> => opt,
    "role": Option<String> => opt,
    "roles": Vec<String> => opt,
    "allowed_companies": Vec<CompanyCode> => opt,
    "allowed_plants": Vec<PlantId> => opt,
});

impl_object_schema!(UpdateMemberInput, "UpdateMemberRequest", {
    "role": Option<String> => opt,
    "roles": Vec<String> => opt,
    "allowed_companies": Option<Vec<CompanyCode>> => opt,
    "allowed_plants": Option<Vec<PlantId>> => opt,
    "is_active": Option<bool> => opt,
});

impl_object_schema!(TenantMemberView, "TenantMemberEntry", {
    "user_id": String,
    "email": String,
    "display_name": String,
    "is_active": bool,
    "created_at": String,
    "role": String,
    "roles": Vec<Role>,
    "role_labels": Vec<String>,
    "allowed_companies": Vec<CompanyCode>,
    "allowed_plants": Vec<PlantId>,
    "is_local_owner": bool,
});

impl_object_schema!(MembersListReply, "MembersListReply", {
    "tenant": String,
    "members": Vec<TenantMemberView>,
    "can_manage": bool,
    "available_roles": Vec<String>,
});

impl_object_schema!(GrantMemberOutcome, "MemberCreatedReply", {
    "member": TenantMemberView,
    "created_user": bool,
    "temporary_password_generated": bool,
});

impl_object_schema!(MemberUpdatedReply, "MemberUpdatedReply", {
    "member": TenantMemberView,
});

impl_object_schema!(VerificationCheck, "VerificationCheck", {
    "id": String,
    "label": String,
    "passed": bool,
    "summary": String,
    "count": usize,
    "issues": Vec<String>,
});

impl_object_schema!(WorkspaceVerificationReport, "WorkspaceVerificationReport", {
    "passed": bool,
    "company_code": String,
    "company_name": String,
    "currency": String,
    "verified_at": String,
    "bomcad_version": String,
    "event_count": u64,
    "latest_seq": u64,
    "closed_periods": Vec<String>,
    "audit_digest_sha256": String,
    "head_chain_hash": Option<String>,
    "checks": Vec<VerificationCheck>,
});
