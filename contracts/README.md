# Bomcad Platform Contracts

This directory holds the generated OpenAPI specification and domain event catalog shared across the Bomcad HTTP server (`crates/server`), CLI/MCP tools, and clients (`web/app/`, `Bomcad.app`, Tauri desktop, iOS/Android mobile, and Paired Remote PWA).

## Contract Files

| File | Purpose |
| --- | --- |
| [`openapi.yaml`](./openapi.yaml) | Generated OpenAPI 3.1.0 specification covering every `/api/*` endpoint, typed request/response envelope, query parameters, `expected_version` optimistic concurrency, and route access rules. |
| [`events_v2.json`](./events_v2.json) | Canonical `EventEnvelope` schema, GL account code table, and `aggregate_type` / `event_type` catalog across all domains. |

## Server Invariants

1. **Single Typed Route Table:** Every HTTP endpoint is registered once in `crates/server/src/routes.rs` under `/api/*`, with `/api/status`, `/api/openapi.json`, `/api/auth/*`, `/api/tenants*`, `/api/tenants/{tenant}/events` (SSE), `/api/tenants/{tenant}/odata/*` (OData v4), and signed `/api/webhooks/{provider}` routes.
2. **Code Is the Contract:** `contracts/openapi.yaml` is generated directly from the Rust handler signatures and route table in `crates/server`. The `contracts_openapi_yaml_matches_route_table` test enforces zero drift between the running server and the committed YAML.
3. **Database-per-Tenant SQLite WAL:** Every `/api/tenants/{tenant}/*` route resolves to `<workspace>/.bomcad/tenants/{tenant}/workspace.sqlite` (pooled concurrent readers, serialized writer, and atomic in-transaction CQRS tables). Authentication state lives in `<workspace>/.bomcad/auth.sqlite`.
4. **Fail-Closed Auth & Strict CORS:** Every non-public route verifies a `bomcad_session` `HttpOnly` cookie or `Authorization: Bearer <token>` (`bct_...`, `bcl_...`, or draft-only `bca_...`) through the single access layer in `crates/server/src/caller.rs` and `crates/server/src/gate.rs`.
5. **Exact Decimal Wire Precision:** Monetary amounts, FX rates, tax rates, and inventory quantities serialize as decimal strings (`^-?\d+(\.\d+)?$`), matching `rust_decimal::serde::str`.

## Regenerating the Contract & TypeScript Types

Regenerate `contracts/openapi.yaml` from the Rust route table:

```bash
BOMCAD_WRITE_OPENAPI=1 cargo test -p bomcad-server --test server_tests contracts_openapi_yaml_matches_route_table
```

Regenerate `web/app/src/api/generated/schema.d.ts` from `contracts/openapi.yaml`:

```bash
cd web/app && npm run codegen:openapi
```

## Validating Contracts

```bash
cargo test -p bomcad-server --test server_tests contracts_openapi_yaml_matches_route_table
python3 -c 'import json; json.load(open("contracts/events_v2.json")); print("events_v2.json OK")'
```
