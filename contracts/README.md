# Bomcad Platform Contracts (v2 · Frozen Wave 1 Gate)

This directory holds the single, canonical wire contract, domain event catalog, and error envelope shared across all Bomcad v2 Rust servers, CLI/MCP adapters, and TypeScript clients (`web/app/`, `Bomcad.app`, Tauri desktop, mobile offline app, and Paired Remote PWA).

## Contract Files

| File | Purpose |
| --- | --- |
| [`openapi_v2.yaml`](./openapi_v2.yaml) | OpenAPI 3.1.0 specification covering every `/api/v2/*` endpoint, request/response payload, CAS `expected_version` contract, and auth scheme. |
| [`events_v2.json`](./events_v2.json) | Canonical `EventEnvelope` v2 schema, GL account code table, complete `aggregate_type` / `event_type` catalog across all domains, and v1→v2 `UpcasterRegistry` aliases. |
| [`error_envelope.json`](./error_envelope.json) | JSON Schema (Draft 2020-12) for `{ "ok": true, "data": ... }` / `{ "ok": false, "error": { "code", "message", "details" } }` envelopes and exact HTTP status mapping (`401`, `403`, `404`, `405`, `409`, `422`, `500`). |

## Non-Negotiable v2 Invariants

1. **Zero In-App AI Competition:** Zero embedded LLM/VLM SDKs, zero chat endpoints, zero `"Ask your agent..."` sheets, zero `.bomcad/revisions.sqlite`, and zero synthetic `-ALT-FIT` fabrication. External agent harnesses (Claude Code, Antigravity, Codex, OpenCode) read via CLI/MCP and submit schema-validated drafts through `/api/v2/tenants/{tenant}/proposals` for deterministic Rust verification and 1-click human approval.
2. **ONE Unified Hierarchy:** `Area` (`engineering` | `operations` | `books`) → `Scope` (`project` | `workspace` | `company`) → `Destinations`. Each Area works standalone out of the box (e.g., Books requires no CAD/Builds to invoice a service), while multi-Area tenants share one live SQLite database with zero split-brain.
3. **Database-per-Tenant SQLite WAL:** Every `/api/v2/tenants/{tenant}/*` route resolves strictly to `<data_dir>/tenants/{tenant}/workspace.sqlite` (pooled concurrent readers + serialized writer + atomic in-transaction CQRS tables; optional enterprise Postgres scale-out behind the same `StorageBackend` trait). Zero financial or PII data is ever written into tracked CAD Git repos.
4. **Fail-Closed Auth & Strict CORS:** No plaintext `X-Bomcad-Role` header elevation and no `CorsLayer::permissive()`. Every non-public route verifies a Bearer token, HttpOnly session cookie, or desktop loopback-exchanged session against per-tenant RBAC.
5. **Exact Decimal Wire Precision:** All money amounts, FX rates, tax rates, and inventory quantities (including 6-dp bar stock) are serialized as decimal strings (`^-?\d+(\.\d+)?$`), matching `rust_decimal::serde::str`.
6. **Screenshot-First Inspector & 4-Surface 2×2 Parity:** Master and operational records include stable `id`, `version`, timestamps, explicit units/currencies, and clickable `deep_link` values for the always-on right-side Properties Inspector across `Comfortable | Dense` × `Light | Dark`.

## Wave 1–3 Ownership Boundaries

Workers MUST NOT diverge from these route prefixes, event names, or error codes without a coordinated Gate update.

| Wave / Swarm | Route Ownership (`/api/v2/...`) | Event Domains (`events_v2.json`) | Primary Crates / Surfaces |
| --- | --- | --- | --- |
| **Wave 1 · `S1-PLATFORM`** | `/health`, `/auth/*`, `/tenants*`, `/tenants/{t}/stream`, `/tenants/{t}/events`, `/tenants/{t}/overview`, `/tenants/{t}/master/*` (all 21 entities + `/accounts`) | `master`, `auth_audit` | `erp-core`, `platform-db`, `auth`, `master`, `server` core, `contracts/` |
| **Wave 2 · `S2-BOOKS-FINANCE`** | `/tenants/{t}/finance/*`, `/tenants/{t}/banking/*`, `/tenants/{t}/checks*`, `/tenants/{t}/service/*`, `/tenants/{t}/exports/accountant*`, `/tenants/{t}/docs/{invoice,quote,check}` | `finance_books`, `banking` | `finance`, `books`, `compliance`, `compliance-global`, `docs-pdf` |
| **Wave 2 · `S3-MFG-CAD-MRP`** | `/tenants/{t}/mrp/*`, `/tenants/{t}/ledger/*`, `/tenants/{t}/procure/*`, `/tenants/{t}/mes/*`, `/tenants/{t}/cad/*`, `/tenants/{t}/docs/{traveler,coc,fai,cert-packet}`, plus live OData v4 `/sap/opu/odata4/bomcad/*` | `ledger`, `mrp`, `procure`, `ops`, `mes`, `quality`, `maintenance`, `ecm`, `sales_quotes` | `ledger`, `mrp`, `procure`, `ops`, `sales`, `mes`, `wms`, `quality`, `maintenance`, `ecm`, `eto`, `configurator`, `field`, `wire`, `sap-bridge`, `cad-bridge`, `step/` |
| **Wave 3 · `S4-HARNESS-MCP`** | `/tenants/{t}/proposals*`, `/tenants/{t}/analyzers/*` | `proposals` | `copilots` (ProposalBus + analyzers), `tools`, `mcp`, `plugin/` |
| **Wave 3 · `S5-INTEGRATIONS`** | `/tenants/{t}/integrations/*`, `/tenants/{t}/migrations/*` | `integrations_migrations` | `integrations`, `cli/src/{erp,migrate}.rs` |
| **Wave 3 · `S6-UI-4SURFACES`** | Consumes generated TypeScript client from `openapi_v2.yaml` across all 4 surfaces | Subscribes to `/tenants/{t}/stream` SSE | `web/app`, `web/remote`, `desktop/tauri`, `app/`, `mobile/` |

> **Note on Chart of Accounts:** Chart of Accounts CRUD sits canonically at `/api/v2/tenants/{tenant}/master/accounts` (with industry template application at `POST .../master/accounts/apply-template`) alongside the 21 transactional master entities.

## Generating TypeScript Types (`S6-UI-4SURFACES`)

Wave 3 UI and SDK packages generate strongly typed request/response definitions directly from `contracts/openapi_v2.yaml` — never hand-write duplicate API interfaces in `web/app/`:

```bash
# Inside web/app/ (or repo root):
npx openapi-typescript ../../contracts/openapi_v2.yaml \
  -o src/api/generated/schema.d.ts \
  --alphabetize \
  --export-type
```

Pair the generated `paths` and `components` types with `openapi-fetch` (or a thin typed `fetch` wrapper) that unwraps `{ ok: true, data, meta }` and normalizes `{ ok: false, error }` against `contracts/error_envelope.json`:

```ts
import createClient from "openapi-fetch";
import type { paths, components } from "./generated/schema";

export type ApiError = components["schemas"]["ApiErrorEnvelope"]["error"];
export const api = createClient<paths>({ baseUrl: "/api/v2" });
```

Commit regenerated `schema.d.ts` whenever Gate contracts advance; CI should assert `git diff --exit-code src/api/generated/schema.d.ts` after running codegen so UI and server types never drift.

## Validating Contracts

Verify YAML syntax, JSON Schema syntax, internal `$ref` resolution, unique `operationId`s, and strict error envelope conformance before committing contract updates:

```bash
ruby -ryaml -rjson -e '
  doc = YAML.safe_load(File.read("contracts/openapi_v2.yaml"), permitted_classes: [], aliases: false)
  raise "expected OpenAPI 3.1.0" unless doc["openapi"] == "3.1.0"
  puts "openapi_v2.yaml OK (#{doc["paths"].size} paths, #{doc.dig("components","schemas").size} schemas)"
'
python3 -c '
import json
for p in ("contracts/error_envelope.json", "contracts/events_v2.json"):
    with open(p) as f:
        json.load(f)
    print(p, "OK")
'
```
