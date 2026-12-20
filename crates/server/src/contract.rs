use std::collections::BTreeMap;

use serde_json::{Map, Value as JsonValue, json};

use crate::caller::Access;
use crate::router::{RouteEntry, RouteTable};
use crate::schema::ResponseContract;

/// Generates a complete OpenAPI 3.1.0 JSON document directly from the live [`RouteTable`].
pub fn openapi_json(table: &RouteTable) -> JsonValue {
    let mut paths_map: BTreeMap<&str, Vec<&RouteEntry>> = BTreeMap::new();
    let mut wildcard_mounts = Vec::new();
    for entry in table.entries() {
        if entry.path.contains("{*") {
            wildcard_mounts.push(json!({
                "path": entry.path,
                "method": entry.method.as_str().to_ascii_lowercase(),
                "operationId": entry.doc.operation_id,
                "summary": entry.doc.summary,
                "area": entry.doc.area,
            }));
            continue;
        }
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

            let is_idempotent_write = path.starts_with("/api/tenants/")
                && crate::idempotency::is_mutating_method(&entry.method);
            if is_idempotent_write {
                params.push(json!({
                    "name": "Idempotency-Key",
                    "in": "header",
                    "required": false,
                    "description": "Unique client retry key (1..=256 printable ASCII). Committed atomically with ledger writes so retries after transient errors, restarts, or lease expiry replay the original committed result without double-posting.",
                    "schema": { "type": "string", "minLength": 1, "maxLength": 256 }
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

            if let Some(req_body) = &entry.contract.request_body {
                op.insert(
                    "requestBody".into(),
                    json!({
                        "required": req_body.required,
                        "content": {
                            req_body.media_type: {
                                "schema": req_body.schema
                            }
                        }
                    }),
                );
            }

            let envelope_schema = |data_schema: &JsonValue| {
                json!({
                    "allOf": [
                        { "$ref": "#/components/schemas/ApiSuccessEnvelope" },
                        {
                            "type": "object",
                            "properties": {
                                "data": data_schema
                            }
                        }
                    ]
                })
            };

            let ok_content = match &entry.contract.response {
                ResponseContract::Binary => json!({
                    "*/*": {
                        "schema": { "type": "string", "format": "binary" }
                    }
                }),
                ResponseContract::EventStream => json!({
                    "text/event-stream": {
                        "schema": { "type": "string" }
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
                        "schema": envelope_schema(data_schema)
                    }
                }),
                ResponseContract::EnvelopeOrBinary { data_schema } => json!({
                    "application/json": {
                        "schema": envelope_schema(data_schema)
                    },
                    "*/*": {
                        "schema": { "type": "string", "format": "binary" }
                    }
                }),
            };

            let mut responses = Map::new();
            for &status in entry.contract.response.statuses() {
                let desc = match status {
                    201 => "Created",
                    202 => "Accepted",
                    _ => "Success",
                };
                let mut resp_obj = Map::new();
                resp_obj.insert("description".into(), json!(desc));
                if is_idempotent_write {
                    resp_obj.insert(
                        "headers".into(),
                        json!({
                            "Idempotency-Replayed": {
                                "description": "Set to 'true' when the response was replayed or recovered from an earlier committed Idempotency-Key execution, and 'false' on initial execution.",
                                "schema": { "type": "string", "enum": ["true", "false"] }
                            }
                        }),
                    );
                }
                resp_obj.insert("content".into(), ok_content.clone());
                responses.insert(status.to_string(), JsonValue::Object(resp_obj));
            }
            if is_idempotent_write {
                responses.insert(
                    "409".into(),
                    json!({
                        "description": "Conflict: Idempotency-Key reused with a different payload (IDEMPOTENCY_PAYLOAD_MISMATCH), key already executing concurrently (IDEMPOTENCY_KEY_IN_FLIGHT), or stale expected_version (CONCURRENCY_CONFLICT).",
                        "content": {
                            "application/json": {
                                "schema": { "$ref": "#/components/schemas/ApiErrorEnvelope" }
                            }
                        }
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
        "x-wildcard-mounts": wildcard_mounts,
    })
}

/// Renders the live [`RouteTable`] OpenAPI 3.1.0 contract as deterministic 2-space YAML.
pub fn openapi_yaml(table: &RouteTable) -> String {
    let spec = openapi_json(table);
    let mut out = String::with_capacity(128 * 1024);
    out.push_str("# Generated from crates/server/src/routes.rs. Do not edit by hand.\n");
    write_yaml_value(&spec, 0, &mut out);
    out
}

fn is_plain_yaml_key(key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    if key.starts_with('/') {
        return !key
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, ':' | '#' | '"' | '\'' | '\\'));
    }
    key.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'$'))
        && !matches!(
            key,
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n"
        )
        && !key.bytes().all(|b| b.is_ascii_digit())
}

fn format_yaml_key(key: &str) -> String {
    if is_plain_yaml_key(key) {
        key.to_string()
    } else {
        serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""))
    }
}

fn is_plain_yaml_scalar(s: &str) -> bool {
    if s.is_empty()
        || s.len() > 120
        || s.starts_with(' ')
        || s.ends_with(' ')
        || matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n" | "~"
        )
    {
        return false;
    }
    let first = s.as_bytes()[0];
    if !first.is_ascii_alphabetic() && first != b'/' {
        return false;
    }
    !s.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                ':' | '#' | '"' | '\'' | '\\' | '{' | '}' | '[' | ']' | ',' | '&' | '*' | '!'
                    | '|' | '>' | '%' | '@' | '`'
            )
    })
}

fn format_yaml_scalar(s: &str) -> String {
    if is_plain_yaml_scalar(s) {
        s.to_string()
    } else {
        serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
    }
}

fn write_indent(indent: usize, out: &mut String) {
    for _ in 0..indent {
        out.push(' ');
    }
}

fn write_yaml_value(val: &JsonValue, indent: usize, out: &mut String) {
    match val {
        JsonValue::Null => out.push_str("null\n"),
        JsonValue::Bool(b) => {
            out.push_str(if *b { "true\n" } else { "false\n" });
        }
        JsonValue::Number(n) => {
            out.push_str(&n.to_string());
            out.push('\n');
        }
        JsonValue::String(s) => {
            out.push_str(&format_yaml_scalar(s));
            out.push('\n');
        }
        JsonValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]\n");
                return;
            }
            for item in items {
                write_indent(indent, out);
                match item {
                    JsonValue::Object(map) if !map.is_empty() => {
                        out.push_str("- ");
                        write_yaml_object_entries(map, indent + 2, true, out);
                    }
                    JsonValue::Array(nested) if !nested.is_empty() => {
                        out.push_str("-\n");
                        write_yaml_value(item, indent + 2, out);
                    }
                    _ => {
                        out.push_str("- ");
                        write_yaml_value(item, indent + 2, out);
                    }
                }
            }
        }
        JsonValue::Object(map) => {
            if map.is_empty() {
                out.push_str("{}\n");
                return;
            }
            write_yaml_object_entries(map, indent, false, out);
        }
    }
}

fn write_yaml_object_entries(
    map: &Map<String, JsonValue>,
    indent: usize,
    first_inline: bool,
    out: &mut String,
) {
    for (idx, (key, val)) in map.iter().enumerate() {
        if !(first_inline && idx == 0) {
            write_indent(indent, out);
        }
        out.push_str(&format_yaml_key(key));
        match val {
            JsonValue::Object(child) if child.is_empty() => {
                out.push_str(": {}\n");
            }
            JsonValue::Array(child) if child.is_empty() => {
                out.push_str(": []\n");
            }
            JsonValue::Object(_) | JsonValue::Array(_) => {
                out.push_str(":\n");
                write_yaml_value(val, indent + 2, out);
            }
            _ => {
                out.push_str(": ");
                write_yaml_value(val, indent + 2, out);
            }
        }
    }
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
