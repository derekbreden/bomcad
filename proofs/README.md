# Verifying Bomcad's ERP Core

For a one-page trust-boundary matrix and 5-minute evaluation checklist, see [TRUST.md](TRUST.md) (or run `bomcad verify --manifest`).

## Architecture

Bomcad splits business-rule assurance into two layers:

1. **Zero-dependency Verified Kernel ([crates/erp-kernel](../crates/erp-kernel/src/lib.rs)).**
   Ten pure integer modules hold the invariant accounting, inventory, reservation, allocation,
   payroll/sales-tax, and shop-floor laws: multi-currency double-entry balance, proportional
   allocation and banker's rounding, arbitrary-length FIFO layer depletion, stock reservation and
   available-to-promise conservation, credit and deposit settlement, check void lifecycle,
   fiscal period finality, reciprocal intercompany elimination, shop-floor operation flow
   with APS transfer-batch bounds, and US payroll register / sales-tax arithmetic (`tax_payroll.rs`).
   - Zero external crate dependencies (`#![forbid(unsafe_code)]`).
   - Verified directly by `verus --no-cheating` (249 verification conditions, 0 errors).
   - Exports proof-carrying types with private fields (`BalancedPosting`, `AllocatedShares`,
     `CumulativeShares`, `FifoDepletion`, `StockAvailability`, `CreditApplication`,
     `DepositAllocation`, `DepositReplay`, `VoidPostingBatch`, `EliminationOffset`,
     `ConfirmedOpSlot`, `TransferredOpSlot`, `ExpandedLotSupply`, `OverlapSplit`,
     `VerifiedPayrollLine`, `VerifiedPayrollBatch`, `VerifiedTaxQuote`) so outer
     crates cannot forge or silently discard verified transitions.
   - No other crate carries `verus_only` annotations.

2. **Outer-shell assurances (plain Rust engines, SQLite, and Lean 4 oracles).**
   - **Store-level boundary invariants & tamper-evident event chain:** `InMemoryEventStore`,
     `JsonlSqliteStore`, and `TenantDb` all run `validate_store_events` (journal balance via
     `bomcad_erp_kernel::journal::verify_balanced`, stock movement quantity/valuation sanity,
     and fiscal period key validation) and enforce closed fiscal periods via
     `bomcad_erp_kernel::period::PeriodState` before persisting events. `TenantDb` uses SQLite
     WAL with `PRAGMA synchronous = FULL` and writes a migration-v5 SHA-256 hash chain
     (`event_chain_hash`) across every persisted row in `events`, plus fail-closed `manifest.json`
     backup/restore verification with pre-swap attachment staging.
   - **Compile-time financial guardrails:** `erp-kernel`, `erp-core`, `ledger`, `finance`,
     and `books` deny `clippy::float_arithmetic` and `clippy::unwrap_used` in production
     code with zero `#[allow]` escape hatches.
   - **Independent Lean 4 models (`proofs/*.lean`):** 6 models prove 87 theorems across
     arbitrary finite histories and emit executable JSON traces compared against Bomcad's
     public APIs in 12 `agrees_with_lean` harnesses.
   - **HTTP `Idempotency-Key` retry protection (`crates/platform-db`, `crates/server`):**
     Every mutating tenant route (`POST`, `PUT`, `PATCH`, `DELETE`) claims keys atomically in
     SQLite (`http_idempotency_keys`) after authentication: identical retries replay the saved
     response (`Idempotency-Replayed: true`), mismatched bodies or concurrent in-flight
     duplicates return `409 Conflict`, server `5xx` errors release the slot, and abandoned
     in-flight slots clear on server open or after a 300s stale lease timeout.
   - **Live workspace verification (`crates/books/src/verify.rs`, `GET /api/tenants/{tenant}/verify`,
     `bomcad verify`, and `Verify books` in the UI):** Replays a company's live `workspace.sqlite`
     or `.tar.gz` backup archive through `erp-kernel` (event hash chain, journals, trial balance
     as of latest posting date, closed periods & checkpoint replay hashes, inventory/reservations,
     customer deposits, and AP/AR subledgers) and produces a deterministic actor/timestamp-bound
     SHA-256 audit digest plus printable CPA summary.
   - **Randomized differential, race, retry, and migration fuzzing (`proptest`):** 9 test suites
     hammer the real `Decimal`, SQLite, HTTP, and QuickBooks migration shells against the kernel
     and reference oracles across random histories, including competing-clerk stock reservation
     races, HTTP retry storms, bank reconciliation, period close/reopen/reversals, mid-transaction
     SQLite trigger faults, competing-writer close races, zero-write on rejection, GL reconciliation,
     database reopen with full projection rebuild, and QuickBooks `.IIF` import -> verify -> CPA ZIP
     round trips (`crates/integrations/tests/quickbooks_roundtrip_fuzzer.rs`).
   - **Anti-theater CI enforcement ([scripts/verify_kernel.py](../scripts/verify_kernel.py),
     [.github/workflows/verify-kernel.yml](../.github/workflows/verify-kernel.yml)):**
     verifies Verus `--no-cheating`, Lean `-DwarningAsError=true` with zero `sorry`/`axiom`,
     zero `verus_only` outside `crates/erp-kernel`, production callers for every public
     kernel function, store-level invariants and closed-period locks on all three event
     stores, and financial-crate Clippy denials.
   - **On-demand mutation check ([scripts/mutate_chokepoints.py](../scripts/mutate_chokepoints.py)):**
     flips or removes 18 outer-shell guards across `erp-core`, `platform-db`, `ledger`,
     `books`, and `ops` to confirm every guard causes a real test failure when broken.

## Guarantees and boundaries

**Lean** proves rules about independent models. **Verus** checks every module in
`crates/erp-kernel` compiled into Bomcad. **Differential and SQLite tests** exercise
the `Decimal`, currency, storage, and concurrency boundaries outside integer arithmetic.

| Decision | Lean model | Verus-verified kernel (`crates/erp-kernel`) | Outer-shell evidence and limits |
| --- | --- | --- | --- |
| Do debits equal credits in every currency? | [Accounting](Accounting.lean) preserves statement balance across dated postings and reversals. | [journal.rs](../crates/erp-kernel/src/journal.rs): multi-currency balance, overflow checks, reversal conservation (`BalancedPosting`). | Enforced at `InMemoryEventStore`, `JsonlSqliteStore`, and `TenantDb` append boundaries; [kernel_differential.rs](../crates/erp-core/tests/kernel_differential.rs) fuzzes random multi-currency entries and 1-unit perturbations. |
| Which line gets the last penny or unit? | — | [allocation.rs](../crates/erp-kernel/src/allocation.rs): exact remainder reconciliation and cumulative banker's rounding (`AllocatedShares`, `CumulativeShares`). | [allocation/mod.rs](../crates/erp-core/src/allocation/mod.rs) supplies exact `BigUint` weights and tie-breaking; [kernel_differential.rs](../crates/erp-core/tests/kernel_differential.rs) fuzzes trailing-zero scales (`2.0`, `2.00`), fractions, JPY/USD/KWD. |
| What cost leaves the warehouse on FIFO issue? | [Operations](Operations.lean) proves arbitrary-length FIFO layer quantity and value conservation. | [fifo.rs](../crates/erp-kernel/src/fifo.rs): oldest-first depletion, exact qty/value conservation, zero residual value on exhausted layers (`FifoDepletion`). | Wired into [ledger/src/service.rs](../crates/ledger/src/service.rs); [fifo_differential.rs](../crates/ledger/tests/fifo_differential.rs) fuzzes random receipts/issues/over-issues against the kernel and `StockLedger::reconcile`, alongside 8-step `fifo_agrees_with_lean`. |
| Can two clerks promise the same last unit on the shelf? | — | [reservation.rs](../crates/erp-kernel/src/reservation.rs): `reserved <= on_hand`, `available = on_hand - reserved`, atomic reserve/release/issue/fulfill transitions (`StockAvailability`). | Wired fail-closed into [ledger/src/projection.rs](../crates/ledger/src/projection.rs) and [ledger/src/service.rs](../crates/ledger/src/service.rs); [reservation_differential.rs](../crates/ledger/tests/reservation_differential.rs) fuzzes random state sequences and runs competing 3-clerk SQLite races. |
| Can a retried HTTP request double-post a journal or payment? | — | — | Atomic SQLite `http_idempotency_keys` claim + replay in [platform-db/src/http_idempotency.rs](../crates/platform-db/src/http_idempotency.rs) and [server/src/idempotency.rs](../crates/server/src/idempotency.rs); [idempotency_tests.rs](../crates/server/tests/idempotency_tests.rs) covers restart replay, payload mismatch, 8-way concurrent storms, and randomized retry schedules. |
| Can this check be voided? | [Checks](Checks.lean) preserves bank and bill balances and rejects backdated overlap. | [checks.rs](../crates/erp-kernel/src/checks.rs): void decision state machine and atomic event batch order (`VoidPostingBatch`). | [35 check steps](../crates/books/src/checks/tests/void.rs) compare Books against Lean with reopen and rebuild, alongside competing-writer and interrupted-posting SQLite tests. |
| How much of a vendor bill or credit remains? | [Payables](Payables.lean) bounds spending and preserves net debt across finite histories. | [settlement.rs](../crates/erp-kernel/src/settlement.rs): credit settlement bounds and net debt conservation (`CreditApplication`). | [74 steps](../crates/books/src/purchasing/payables.rs) compare Books/Finance against Lean; [books_differential.rs](../crates/books/tests/books_differential.rs) fuzzes random bill/payment/credit SQLite histories with reopen and projection rebuild. |
| Can a customer reuse a deposit? | [Accounting](Accounting.lean) exhausts a spent advance and preserves net balances. | [settlement.rs](../crates/erp-kernel/src/settlement.rs): deposit availability, allocation, replay, and overspend rejection (`DepositAllocation`, `DepositReplay`). | Wired fail-closed in [builds_sales.rs](../crates/books/src/builds_sales.rs); [books_differential.rs](../crates/books/tests/books_differential.rs) fuzzes random recognitions and verifies tampered overspends fail closed. |
| Which receipts are still waiting for the bank? | [Accounting](Accounting.lean) proves one-to-one and split/batch matching conserve totals without reusing a line or receipt. | Journal balance enforced on every batch deposit posting. | `batch_matching_agrees_with_lean` in [accounting.rs](../crates/books/src/accounting.rs) and randomized SQLite bank-reconciliation state-machine + fault fuzzer in [banking_and_period_differential.rs](../crates/books/tests/banking_and_period_differential.rs). |
| Can a late entry change a closed month? | [Accounting](Accounting.lean) preserves earlier statements past a close cutoff. | [period.rs](../crates/erp-kernel/src/period.rs): period close finality and write permission (`PeriodState`). | Enforced at append time in `InMemoryEventStore`, `JsonlSqliteStore`, and `TenantDb`, fuzzed across reversals, SQLite faults, and competing writers in [banking_and_period_differential.rs](../crates/books/tests/banking_and_period_differential.rs). |
| Can the next shop step start or pull units? | [ShopFloor](ShopFloor.lean) proves yield bounds, arbitrary-chain unit conservation, hold/send-ahead flush, remake monotonicity, and APS overlap bounds. | [op_flow.rs](../crates/erp-kernel/src/op_flow.rs): confirm, transfer, remake supply expansion, last transfer batch, and head/tail minute split (`ConfirmedOpSlot`, `TransferredOpSlot`, `ExpandedLotSupply`, `OverlapSplit`). | Wired into [ops](../crates/ops/src/transfer_ops.rs) and [mrp](../crates/mrp/src/aps_overlap.rs); 43-step `shop_floor_agrees_with_lean`, 6-case `aps_overlap_agrees_with_lean`, and randomized fuzzers in [op_flow_differential.rs](../crates/ops/tests/op_flow_differential.rs) and [aps_overlap_tests.rs](../crates/mrp/tests/aps_overlap_tests.rs). |
| Which intercompany balances cancel? | [Group](Group.lean) reconciles FX gains and restricts elimination to reciprocal partners. | [consolidation.rs](../crates/erp-kernel/src/consolidation.rs): signed reciprocal offset bounded by smaller magnitude (`EliminationOffset`). | 50 three-company examples and 4 FX positions in [finance/tests/group/mod.rs](../crates/finance/tests/group/mod.rs). |
| How much can we bill, collect, or absorb in WIP? | [Operations](Operations.lean) bounds order fulfillment, billing limits, payment collection, and work order cost variance. | Journal balance enforced on every posting. | Purchasing, sales, and production `agrees_with_lean` harnesses in `bomcad-procure`, `bomcad-sales`, and `bomcad-ops`. |
| Do payroll splits and sales-tax quotes stay balanced and non-negative? | — | [tax_payroll.rs](../crates/erp-kernel/src/tax_payroll.rs): `gross == withholdings + net`, `h2a <= gross`, `fica = gross - h2a`, batch total conservation, and `total == subtotal + tax` (`VerifiedPayrollLine`, `VerifiedPayrollBatch`, `VerifiedTaxQuote`). | Wired fail-closed into [books/src/tax_payroll.rs](../crates/books/src/tax_payroll.rs) with atomic single-batch journal persistence and modified-replay rejection. |
| Has any persisted ledger event or backup archive been altered? | — | — | Migration v5 SHA-256 `event_chain_hash` ([platform-db/src/event_chain.rs](../crates/platform-db/src/event_chain.rs)), mandatory `manifest.json` + staged attachment restore ([platform-db/src/registry.rs](../crates/platform-db/src/registry.rs)), and 7-check live verifier ([books/src/verify.rs](../crates/books/src/verify.rs)). |

### Explicit trust boundaries

- **Inside formal proofs:** integer minor-unit conservation, bounds, monotonicity, tie-breaking,
  state-machine safety, and absence of arithmetic overflow inside `crates/erp-kernel` and
  `proofs/*.lean`.
- **Covered by randomized differential, crash, and concurrency tests:** `rust_decimal::Decimal`
  conversion, currency scaling, FX translation, SQLite transaction atomicity, event-log replay,
  and multi-connection locking.
- **Outside formal proofs:** `rustc`/LLVM code generation, SQLite and OS filesystem durability
  under physical power loss, network delivery, and 3D CAD floating-point mesh geometry.

## Run verification

Use [Verus](https://github.com/verus-lang/verus/releases) `0.2026.12.13.c2ee748`
with Rust `1.100.1` and [Lean](https://github.com/leanprover/lean4/releases) `4.37.1`.

```sh
# Fast check (~7s): Verus --no-cheating + Lean 4 + anti-theater wiring audit
python3 scripts/verify_kernel.py

# Full check: also runs all 12 agrees_with_lean harnesses, 9 differential/migration suites, workspace verify, and financial Clippy
python3 scripts/verify_kernel.py --with-rust

# Trust-boundary manifest from the compiled binary
bomcad verify --manifest

# Live workspace or backup integrity check (exit 0 when every check ties out, 1 on any issue)
bomcad verify /path/to/workspace.sqlite --json

# On-demand mutation check: mutates 18 outer-shell guards and verifies each fails a test
python3 scripts/mutate_chokepoints.py
```

Ordinary Cargo builds omit Verus annotations and require neither Verus nor Lean.

```sh
cargo test --locked -p bomcad-erp-kernel -p bomcad-erp-core -p bomcad-platform-db \
  -p bomcad-ledger -p bomcad-finance -p bomcad-procure -p bomcad-sales \
  -p bomcad-ops -p bomcad-mrp -p bomcad-books -p bomcad-fit
```

## Adding a kernel law

Start with a wrong result that still balances. Add the pure integer law and its
proof-carrying return type inside `crates/erp-kernel/src/`, prove it under
`verus --no-cheating`, wire the production choke point in the outer crate so callers
cannot forge or discard the result, add a Lean model or randomized differential fuzzer
for the `Decimal`/SQLite boundary, and confirm `python3 scripts/verify_kernel.py --with-rust`
passes.
