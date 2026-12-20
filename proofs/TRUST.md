# Bomcad Trust Boundary & 5-Minute Audit Guide

This page states what Bomcad formally verifies, what it enforces cryptographically or atomically at runtime, what it tests with randomized fuzzers, and what remains outside those guarantees.

## 5-Minute Verification Checklist

Run these commands on a fresh checkout or against a live workspace database:

```sh
# 1. Machine-readable trust boundary manifest from the compiled binary
bomcad verify --manifest

# 2. Formal kernel proofs + Lean 4 models + production wiring check (~7s)
python3 scripts/verify_kernel.py

# 3. Full Rust verification: Lean parity harnesses, 9 proptest fuzzers, and Clippy float/unwrap denials
python3 scripts/verify_kernel.py --with-rust

# 4. Dry-run and commit a QuickBooks Desktop (.IIF) migration, then verify the live SQLite vault
bomcad migrate quickbooks path/to/company.iif --tenant audit-demo --root ./scratch --commit
bomcad verify ./scratch/.bomcad/tenants/audit-demo/workspace.sqlite --json

# 5. Round-trip bank import, CPA ZIP package, CPA adjustments, and portable QuickBooks IIF export
bomcad books import-bank path/to/statement.csv --tenant audit-demo --root ./scratch
bomcad books export-cpa ./scratch/cpa-package.zip --tenant audit-demo --root ./scratch --from 2026-01-01 --to 2026-12-31
bomcad books import-cpa-adjustments ./scratch/adjustments.csv --tenant audit-demo --root ./scratch
bomcad books export-iif ./scratch/export.iif --tenant audit-demo --root ./scratch
```

## Guarantee Matrix

| Layer | Mechanism | Concrete Scope | Command / Evidence |
| --- | --- | --- | --- |
| **Zero-dependency kernel** | Verus (`--no-cheating`), `#![forbid(unsafe_code)]`, zero external crates | 10 modules, 249 verification conditions: multi-currency journal balance, exact remainder & cumulative banker's rounding, FIFO depletion, stock reservations (`reserved <= on_hand`), credit & deposit settlement, check void lifecycle, fiscal period finality, intercompany elimination, shop-floor operation transfer & APS overlap, and US payroll / sales-tax arithmetic (`tax_payroll.rs`). Proof-carrying return types have private fields so callers cannot forge transitions. | `python3 scripts/verify_kernel.py` (`crates/erp-kernel/src/`) |
| **Independent formal models** | Lean 4 (`-DwarningAsError=true`, zero `sorry`/`axiom`) | 6 standalone models (`Accounting`, `Checks`, `Group`, `Operations`, `Payables`, `ShopFloor`) proving 87 theorems over arbitrary finite histories, checked against production APIs by 12 `agrees_with_lean` harnesses. | `proofs/*.lean`, `python3 scripts/verify_kernel.py --with-rust` |
| **Anti-theater wiring audit** | Automated static audit in CI | Confirms zero `verus_only` annotations outside `crates/erp-kernel`, every `pub fn` in `crates/erp-kernel/src` is called from production (non-test) code, and all three event stores invoke `validate_store_events` plus closed-period checks. | `scripts/verify_kernel.py` |
| **Financial compile-time locks** | Workspace Clippy denials | `erp-kernel`, `erp-core`, `ledger`, `finance`, and `books` deny `clippy::float_arithmetic` and non-test `clippy::unwrap_used` with zero `#[allow]` escape hatches. | `python3 scripts/verify_kernel.py --with-rust` |
| **Tamper-evident SQLite storage** | Migration v5 SHA-256 event hash chain + WAL `synchronous = FULL` | Every row in `events` stores `event_chain_hash = SHA-256(prev_hash \|\| seq \|\| id \|\| company \|\| plant \|\| actor \|\| writer \|\| aggregate_type \|\| aggregate_id \|\| event_type \|\| occurred_at \|\| payload_json)`. Tampering, reordering, or deleting any interior row fails `bomcad verify`; pass `--expect-head <hash>` / `--expect-min-seq <N>` against an externally saved digest to detect truncation of the latest tail rows as well. | `crates/platform-db/src/event_chain.rs`, `crates/cli/src/verify.rs` |
| **Fail-closed backups & restore** | Mandatory `manifest.json` + SHA-256 + staged rollback restore | Backup `.tar.gz` archives (both Bomcad stored-block and standard compressed gzip) require `manifest.json` SHA-256 verification for `workspace.sqlite` and all attachments. Restore verifies SQLite `PRAGMA integrity_check`, event hash chain, and live ledger tie-out, stages complete `attachments/` and `files/` trees before swapping SQLite and attachment/file directories in a staged rename sequence, and rolls back SQLite plus directories while surfacing any rollback error explicitly. | `crates/platform-db/src/registry.rs`, `bomcad verify backup.tar.gz` |
| **HTTP retry idempotency** | Migration v6 commit-bound SQLite `http_idempotency` + OpenAPI `Idempotency-Key` | All mutating tenant HTTP routes accept `Idempotency-Key` (sent automatically by the web client). Completed requests replay their cached status, `Content-Type` header, and body (`Idempotency-Replayed: true`). `TenantDb::append_events_in_tx` also transitions the key from `in_flight` to durable `committed` inside the same SQLite transaction as the event rows so a crash or restart before response save cannot double-post and instead reconstructs the committed result (`200 OK` domain record on `/books/op/*`, `201 Created` on journal routes); payload mismatches return `409 Conflict`. | `crates/platform-db/src/http_idempotency.rs`, `crates/server/src/idempotency.rs`, `crates/server/tests/idempotency_tests.rs` |
| **Role separation & CPA collaboration** | Least-privilege RBAC (`Role::Cashier`, `Role::Accountant`, `Role::Auditor`) | Counter clerks with `Role::Cashier` ring concurrent counter sales (cash/card/store credit, stock reservation, returns) while stock write-offs/cycle-count adjustments/reversals (`Permission::AdjustStock`), GL posting, period close, COA mutations, unlinked credits, and CPA exports return `403 Forbidden`. CPAs can sign in directly with `Role::Auditor` (read-only) or `Role::Accountant`, or return filled `10_cpa_adjustments_template.csv` via `bomcad books import-cpa-adjustments` (content-checked against prior adjustments). | `crates/erp-core/src/rbac.rs`, `crates/books/tests/counter_sales.rs` |
| **Fail-closed CPA & IIF exports** | Pre-export live `verify_workspace` gate + review exceptions | `bomcad books export-cpa`, `bomcad books export-iif`, and `GET /api/tenants/{tenant}/exports/accountant/download` run all 8 verification checks before emitting files and refuse export if the event chain, closed checkpoints/chart classifications, trial balance, deposits, inventory/WIP, AR/AP subledgers, or referenced source attachments fail. `manifest.json` and schedules explicitly call out GL payroll, loan, or fixed-asset balances lacking supporting registers and leave unknown asset in-service dates blank. | `crates/books/src/export_zip.rs`, `crates/books/src/export_zip/schedules_csv.rs` |
| **Live workspace verification** | `bomcad verify` (read-only), `GET /api/tenants/{tenant}/verify`, UI **Verify books** | Runs 8 independent checks on a live `workspace.sqlite` or `.tar.gz` backup: event hash chain, journal balance, trial balance (as of latest posting date), closed-period checkpoint & chart/tax-line classification replay, inventory/reservations & job-level WIP-to-GL `1310` tie-out, account-grouped customer deposits, AR/AP & GR/IR subledger tie-out, and SHA-256 verification of referenced source attachments, emitting an actor/chart/attachment/timestamp-bound SHA-256 audit digest. | `crates/books/src/verify.rs`, `crates/cli/src/verify.rs` |

## Explicit Out-of-Scope Boundaries

Bomcad does **not** claim formal proof or built-in coverage for:

1. **Compiler, SQLite C engine, OS kernel, and disk hardware:** `rustc`/LLVM code generation, SQLite internals, and filesystem durability under physical media corruption or power loss are trusted components outside Verus/Lean.
2. **Direct tax filing & bank/payroll money movement:** Bomcad tracks US sales tax (bounded local rate tables for supported states/ZIPs, returning `supported: false` where unverified), imports payroll registers (Form 941 / Form 943 / H-2A), and exports CPA packages and 1099-NEC/MISC IRIS CSVs, but it does **not** transmit ACH direct deposits, pay EFTPS tax drafts, or e-file returns directly to the IRS or state agencies.
3. **Live bank aggregator feeds:** Bank statements import via standard CSV, OFX/QFX/QBO, or JSON files (no hosted Plaid/Finicity aggregator credentials bundled).
4. **3D CAD geometry arithmetic:** Mesh loading, clearances, rendering, and STEP import (`crates/scene`, `crates/query`, `crates/fit`) use floating-point geometry and are outside the integer financial kernel.
5. **External deployment security:** TLS termination, reverse proxies, host OS hardening, and off-machine backup retention are operator responsibilities when hosting `bomcad serve` beyond localhost.

See [proofs/README.md](README.md) for theorem-to-code mappings and toolchain versions.
