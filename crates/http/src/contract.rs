use std::collections::BTreeMap;

use serde_json::{Map, Value as JsonValue, json};

use crate::caller::Access;
use crate::router::{RouteEntry, RouteTable};
use crate::schema::ResponseContract;

/// Generates a complete OpenAPI 3.1.0 JSON document directly from the live [`RouteTable`].
pub fn openapi_json(table: &RouteTable) -> JsonValue {
    let mut paths_map: BTreeMap<&str, Vec<&RouteEntry>> = BTreeMap::new();
    for entry in table.entries() {
        paths_map.entry(entry.path).or_default().push(entry);
    }

    let mut paths_obj = Map::new();
    for (path, entries) in paths_map {
        let mut ops = Map::new();
        for entry in entries {
            let method_key = entry.method.as_str().to_ascii_lowercase();
            let mut params: Vec<JsonValue> = extract_path_params(path)
                .into_iter()
                .map(|name| {
                    json!({
                        "name": name,
                        "in": "path",
                        "required": true,
                        "schema": { "type": "string" }
                    })
                })
                .collect();

            for qp in &entry.contract.query_params {
                params.push(json!({
                    "name": qp.name,
                    "in": "query",
                    "required": qp.required,
                    "schema": qp.schema,
                }));
            }

            let mut op = Map::new();
            op.insert("operationId".into(), json!(entry.doc.operation_id));
            op.insert("summary".into(), json!(entry.doc.summary));
            op.insert("tags".into(), json!([entry.doc.area]));
            if !params.is_empty() {
                op.insert("parameters".into(), JsonValue::Array(params));
            }

            match entry.access {
                Access::Public => {
                    op.insert("security".into(), json!([]));
                    op.insert("x-bomcad-access".into(), json!({ "kind": "public" }));
                }
                Access::SignedWebhook => {
                    op.insert("security".into(), json!([{ "webhookSignature": [] }]));
                    op.insert("x-bomcad-access".into(), json!({ "kind": "signed_webhook" }));
                }
                Access::SignedIn {
                    allow_agent,
                    allow_pinned,
                } => {
                    op.insert(
                        "security".into(),
                        json!([{ "cookieAuth": [] }, { "bearerAuth": [] }]),
                    );
                    op.insert(
                        "x-bomcad-access".into(),
                        json!({
                            "kind": "signed_in",
                            "allow_agent": allow_agent,
                            "allow_pinned": allow_pinned,
                        }),
                    );
                }
                Access::TenantAny {
                    permissions,
                    allow_agent,
                } => {
                    op.insert(
                        "security".into(),
                        json!([{ "cookieAuth": [] }, { "bearerAuth": [] }]),
                    );
                    let perms: Vec<String> = permissions.iter().map(ToString::to_string).collect();
                    op.insert(
                        "x-bomcad-access".into(),
                        json!({
                            "kind": "tenant",
                            "permissions": perms,
                            "allow_agent": allow_agent,
                        }),
                    );
                }
                Access::TenantRoles { roles, allow_agent } => {
                    op.insert(
                        "security".into(),
                        json!([{ "cookieAuth": [] }, { "bearerAuth": [] }]),
                    );
                    op.insert(
                        "x-bomcad-access".into(),
                        json!({
                            "kind": "tenant_roles",
                            "roles": roles,
                            "allow_agent": allow_agent,
                        }),
                    );
                }
            }

            if let Some(req_schema) = &entry.contract.request_body {
                op.insert(
                    "requestBody".into(),
                    json!({
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": req_schema
                            }
                        }
                    }),
                );
            }

            let ok_content = match &entry.contract.response {
                ResponseContract::Binary => json!({
                    "*/*": {
                        "schema": { "type": "string", "format": "binary" }
                    }
                }),
                ResponseContract::RawJson { schema, .. } => json!({
                    "application/json": {
                        "schema": schema
                    }
                }),
                ResponseContract::Envelope { data_schema, .. }
                | ResponseContract::EnvelopeStatuses { data_schema, .. } => json!({
                    "application/json": {
                        "schema": {
                            "allOf": [
                                { "$ref": "#/components/schemas/ApiSuccessEnvelope" },
                                {
                                    "type": "object",
                                    "properties": {
                                        "data": data_schema
                                    }
                                }
                            ]
                        }
                    }
                }),
            };

            let mut responses = Map::new();
            for &status in entry.contract.response.statuses() {
                let desc = if status == 202 { "Accepted" } else { "Success" };
                responses.insert(
                    status.to_string(),
                    json!({
                        "description": desc,
                        "content": ok_content.clone(),
                    }),
                );
            }
            responses.insert(
                "default".into(),
                json!({
                    "description": "Canonical error envelope",
                    "content": {
                        "application/json": {
                            "schema": { "$ref": "#/components/schemas/ApiErrorEnvelope" }
                        }
                    }
                }),
            );
            op.insert("responses".into(), JsonValue::Object(responses));

            ops.insert(method_key, JsonValue::Object(op));
        }
        paths_obj.insert(path.to_string(), JsonValue::Object(ops));
    }

    let mut schemas = table.schemas().clone().into_map();
    schemas.insert(
        "ResponseMeta".into(),
        json!({
            "type": "object",
            "required": ["server_time"],
            "properties": {
                "request_id": { "type": "string" },
                "tenant_id": { "type": "string" },
                "server_time": { "type": "string", "format": "date-time" },
            },
        }),
    );
    schemas.insert(
        "ApiSuccessEnvelope".into(),
        json!({
            "type": "object",
            "required": ["ok", "data", "meta"],
            "properties": {
                "ok": { "const": true },
                "data": {},
                "meta": { "$ref": "#/components/schemas/ResponseMeta" },
            },
        }),
    );
    schemas.insert(
        "ApiErrorBody".into(),
        json!({
            "type": "object",
            "required": ["code", "message", "retryable"],
            "properties": {
                "code": { "type": "string" },
                "message": { "type": "string" },
                "details": {},
                "request_id": { "type": "string" },
                "retryable": { "type": "boolean" },
            },
        }),
    );
    schemas.insert(
        "ApiErrorEnvelope".into(),
        json!({
            "type": "object",
            "required": ["ok", "error"],
            "properties": {
                "ok": { "const": false },
                "error": { "$ref": "#/components/schemas/ApiErrorBody" },
            },
        }),
    );

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Bomcad HTTP API",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "components": {
            "securitySchemes": {
                "cookieAuth": {
                    "type": "apiKey",
                    "in": "cookie",
                    "name": bomcad_auth::SESSION_COOKIE_NAME,
                },
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer",
                },
                "webhookSignature": {
                    "type": "apiKey",
                    "in": "header",
                    "name": "X-Webhook-Signature",
                },
            },
            "schemas": JsonValue::Object(schemas),
        },
        "paths": paths_obj,
    })
}

pub(crate) fn extract_path_params(path: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            break;
        };
        out.push(&after[..close]);
        rest = &after[close + 1..];
    }
    out
}
