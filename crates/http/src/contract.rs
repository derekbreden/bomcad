use std::collections::BTreeMap;

use serde_json::{Map, Value as JsonValue, json};

use crate::caller::Access;
use crate::routes::{RouteEntry, RouteTable};

/// Generates an OpenAPI 3.1.0 JSON document directly from the live [`RouteTable`].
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
            let params: Vec<JsonValue> = extract_path_params(path)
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
                Access::SignedIn => {
                    op.insert("security".into(), json!([{ "cookieAuth": [] }, { "bearerAuth": [] }]));
                    op.insert("x-bomcad-access".into(), json!({ "kind": "signed_in" }));
                }
                Access::TenantAny {
                    permissions,
                    allow_agent,
                } => {
                    op.insert("security".into(), json!([{ "cookieAuth": [] }, { "bearerAuth": [] }]));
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
            }

            if let Some(req_schema) = entry.doc.request_schema {
                op.insert(
                    "requestBody".into(),
                    json!({
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": { "$ref": format!("#/components/schemas/{req_schema}") }
                            }
                        }
                    }),
                );
            }

            let ok_content = if entry.doc.response_schema == "binary" {
                json!({
                    "application/octet-stream": {
                        "schema": { "type": "string", "format": "binary" }
                    }
                })
            } else {
                json!({
                    "application/json": {
                        "schema": {
                            "allOf": [
                                { "$ref": "#/components/schemas/ApiSuccessEnvelope" },
                                {
                                    "type": "object",
                                    "properties": {
                                        "data": { "$ref": format!("#/components/schemas/{}", entry.doc.response_schema) }
                                    }
                                }
                            ]
                        }
                    }
                })
            };

            let mut responses = Map::new();
            responses.insert(
                entry.doc.success_status.to_string(),
                json!({
                    "description": "Success",
                    "content": ok_content,
                }),
            );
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
                    "name": "bomcad_session",
                },
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer",
                },
            },
            "schemas": {
                "ApiSuccessEnvelope": {
                    "type": "object",
                    "required": ["ok", "data", "meta"],
                    "properties": {
                        "ok": { "const": true },
                        "data": {},
                        "meta": { "type": "object" },
                    },
                },
                "ApiErrorEnvelope": {
                    "type": "object",
                    "required": ["ok", "error"],
                    "properties": {
                        "ok": { "const": false },
                        "error": {
                            "type": "object",
                            "required": ["code", "message", "retryable"],
                            "properties": {
                                "code": { "type": "string" },
                                "message": { "type": "string" },
                                "retryable": { "type": "boolean" },
                            },
                        },
                    },
                },
            },
        },
        "paths": paths_obj,
    })
}

/// Generates a deterministic OpenAPI 3.1.0 YAML document directly from the live [`RouteTable`].
pub fn openapi_yaml(table: &RouteTable) -> String {
    let mut out = String::new();
    out.push_str("openapi: \"3.1.0\"\n");
    out.push_str("info:\n");
    out.push_str("  title: \"Bomcad HTTP API\"\n");
    out.push_str(&format!("  version: \"{}\"\n", env!("CARGO_PKG_VERSION")));
    out.push_str("components:\n");
    out.push_str("  securitySchemes:\n");
    out.push_str("    cookieAuth:\n");
    out.push_str("      type: apiKey\n");
    out.push_str("      in: cookie\n");
    out.push_str("      name: bomcad_session\n");
    out.push_str("    bearerAuth:\n");
    out.push_str("      type: http\n");
    out.push_str("      scheme: bearer\n");
    out.push_str("paths:\n");

    let mut by_path: BTreeMap<&str, Vec<&RouteEntry>> = BTreeMap::new();
    for entry in table.entries() {
        by_path.entry(entry.path).or_default().push(entry);
    }

    for (path, entries) in by_path {
        out.push_str(&format!("  {path}:\n"));
        for entry in entries {
            let method = entry.method.as_str().to_ascii_lowercase();
            out.push_str(&format!("    {method}:\n"));
            out.push_str(&format!("      operationId: {}\n", entry.doc.operation_id));
            out.push_str(&format!("      summary: \"{}\"\n", escape_yaml(entry.doc.summary)));
            out.push_str(&format!("      tags: [{}]\n", entry.doc.area));
            match entry.access {
                Access::Public => {
                    out.push_str("      security: []\n");
                }
                Access::SignedIn | Access::TenantAny { .. } => {
                    out.push_str("      security:\n");
                    out.push_str("        - cookieAuth: []\n");
                    out.push_str("        - bearerAuth: []\n");
                }
            }
            out.push_str("      responses:\n");
            out.push_str(&format!("        \"{}\":\n", entry.doc.success_status));
            out.push_str(&format!("          description: {}\n", entry.doc.response_schema));
        }
    }

    out
}

/// Generates a TypeScript route manifest directly from [`RouteTable`].
pub fn typescript_manifest(table: &RouteTable) -> String {
    let mut out = String::new();
    out.push_str("// Generated from crates/http/src/routes.rs.\n\n");
    out.push_str("export type HttpMethod = \"GET\" | \"POST\" | \"PATCH\" | \"PUT\" | \"DELETE\";\n\n");
    out.push_str("export interface BomcadRouteDescriptor {\n");
    out.push_str("  readonly operationId: string;\n");
    out.push_str("  readonly method: HttpMethod;\n");
    out.push_str("  readonly path: string;\n");
    out.push_str("  readonly area: string;\n");
    out.push_str("  readonly access: \"public\" | \"signed_in\" | \"tenant\";\n");
    out.push_str("  readonly response: string;\n");
    out.push_str("}\n\n");
    out.push_str("export const BOMCAD_ROUTES = [\n");
    for entry in table.entries() {
        let access = match entry.access {
            Access::Public => "public",
            Access::SignedIn => "signed_in",
            Access::TenantAny { .. } => "tenant",
        };
        out.push_str(&format!(
            "  {{ operationId: \"{}\", method: \"{}\", path: \"{}\", area: \"{}\", access: \"{}\", response: \"{}\" }},\n",
            entry.doc.operation_id,
            entry.method.as_str(),
            entry.path,
            entry.doc.area,
            access,
            entry.doc.response_schema,
        ));
    }
    out.push_str("] as const satisfies readonly BomcadRouteDescriptor[];\n");
    out
}

pub fn extract_path_params(path: &str) -> Vec<&str> {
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

fn escape_yaml(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}
