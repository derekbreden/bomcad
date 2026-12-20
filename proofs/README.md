# Verifying Bomcad's ERP Core

## Architecture

Bomcad splits business-rule assurance into two layers:

1. **Zero-dependency Verified Kernel ([crates/erp-kernel](../crates/erp-kernel/src/lib.rs)).**
   Eight pure integer modules hold the invariant accounting, inventory, allocation, and
   shop-floor laws: multi-currency double-entry balance, proportional allocation and
   banker's rounding, arbitrary-length FIFO layer depletion, credit and deposit settlement,
   check void lifecycle, fiscal period finality, reciprocal intercompany elimination, and
   shop-floor operation flow with APS transfer-batch bounds.
   - Zero external crate dependencies (`#![forbid(unsafe_code)]`).
   - Verified directly by `verus --no-cheating` (191 verification conditions, 0 errors).
   - Exports proof-carrying types with private fields (`BalancedPosting`, `AllocatedShares`,
     `CumulativeShares`, `FifoDepletion`, `CreditApplication`, `DepositAllocation`,
     `DepositReplay`, `VoidPostingBatch`, `EliminationOffset`, `ConfirmedOpSlot`,
     `TransferredOpSlot`, `ExpandedLotSupply`, `OverlapSplit`) so outer crates cannot forge
     or silently discard verified transitions.
   - No other crate carries `verus_only` annotations.

2. **Outer-shell assurances (plain Rust engines, SQLite, and Lean 4 oracles).**
   - **Store-level balance choke point:** `InMemoryEventStore`, `JsonlSqliteStore`, and
     `TenantDb` all run `validate_journal_events` before persisting any `journal.posted`
     or `journal.reversed` event, routing every journal through
     `bomcad_erp_kernel::journal::verify_balanced`.
   - **Independent Lean 4 models (`proofs/*.lean`):** 6 models prove 87 theorems across
     arbitrary finite histories and emit executable JSON traces compared against Bomcad's
     public APIs in 12 `agrees_with_lean` harnesses.
   - **Randomized differential fuzzing (`proptest`):** 5 test suites hammer the real
     `Decimal` + SQLite shell against the kernel and reference oracles across random
     action histories, checking zero-write on rejection, GL reconciliation, and database
     reopen with full projection rebuild.
   - **Crash and concurrency tests:** SQLite trigger interruption and multi-connection
     race tests verify atomic commits on check voids, credit applications, deposits,
     bank unmatching, and period closes.
   - **Anti-theater CI enforcement ([scripts/verify_kernel.py](../scripts/verify_kernel.py),
     [.github/workflows/verify-kernel.yml](../.github/workflows/verify-kernel.yml)):**
     verifies Verus `--no-cheating`, Lean `-DwarningAsError=true` with zero `sorry`/`axiom`,
     zero `verus_only` outside `crates/erp-kernel`, production callers for every public
     kernel function, and store-level journal guards on all three event stores.

## Guarantees and boundaries

**Lean** proves rules about independent models. **Verus** checks every module in
`crates/erp-kernel` compiled into Bomcad. **Differential and SQLite tests** exercise
the `Decimal`, currency, storage, and concurrency boundaries outside integer arithmetic.

| Decision | Lean model | Verus-verified kernel (`crates/erp-kernel`) | Outer-shell evidence and limits |
| --- | --- | --- | --- |
| Do debits equal credits in every currency? | [Accounting](Accounting.lean) preserves statement balance across dated postings and reversals. | [journal.rs](../crates/erp-kernel/src/journal.rs): multi-currency balance, overflow checks, reversal conservation (`BalancedPosting`). | Enforced at `InMemoryEventStore`, `JsonlSqliteStore`, and `TenantDb` append boundaries; [kernel_differential.rs](../crates/erp-core/tests/kernel_differential.rs) fuzzes random multi-currency entries and 1-unit perturbations. |
| Which line gets the last penny or unit? | — | [allocation.rs](../crates/erp-kernel/src/allocation.rs): exact remainder reconciliation and cumulative banker's rounding (`AllocatedShares`, `CumulativeShares`). | [allocation/mod.rs](../crates/erp-core/src/allocation/mod.rs) supplies exact `BigUint` weights and tie-breaking; [kernel_differential.rs](../crates/erp-core/tests/kernel_differential.rs) fuzzes trailing-zero scales (`2.0`, `2.00`), fractions, JPY/USD/KWD. |
| What cost leaves the warehouse on FIFO issue? | [Operations](Operations.lean) proves arbitrary-length FIFO layer quantity and value conservation. | [fifo.rs](../crates/erp-kernel/src/fifo.rs): oldest-first depletion, exact qty/value conservation, zero residual value on exhausted layers (`FifoDepletion`). | Wired into [ledger/src/service.rs](../crates/ledger/src/service.rs); [fifo_differential.rs](../crates/ledger/tests/fifo_differential.rs) fuzzes random receipts/issues/over-issues against the kernel and `StockLedger::reconcile`, alongside 8-step `fifo_agrees_with_lean`. |
| Can this check be voided? | [Checks](Checks.lean) preserves bank and bill balances and rejects backdated overlap. | [checks.rs](../crates/erp-kernel/src/checks.rs): void decision state machine and atomic event batch order (`VoidPostingBatch`). | [35 check steps](../crates/books/src/checks/tests/void.rs) compare Books against Lean with reopen and rebuild, alongside competing-writer and interrupted-posting SQLite tests. |
| How much of a vendor bill or credit remains? | [Payables](Payables.lean) bounds spending and preserves net debt across finite histories. | [settlement.rs](../crates/erp-kernel/src/settlement.rs): credit settlement bounds and net debt conservation (`CreditApplication`). | [74 steps](../crates/books/src/purchasing/payables.rs) compare Books/Finance against Lean; [books_differential.rs](../crates/books/tests/books_differential.rs) fuzzes random bill/payment/credit SQLite histories with reopen and projection rebuild. |
| Can a customer reuse a deposit? | [Accounting](Accounting.lean) exhausts a spent advance and preserves net balances. | [settlement.rs](../crates/erp-kernel/src/settlement.rs): deposit availability, allocation, replay, and overspend rejection (`DepositAllocation`, `DepositReplay`). | Wired fail-closed in [builds_sales.rs](../crates/books/src/builds_sales.rs); [books_differential.rs](../crates/books/tests/books_differential.rs) fuzzes random recognitions and verifies tampered overspends fail closed. |
| Which receipts are still waiting for the bank? | [Accounting](Accounting.lean) proves one-to-one and split/batch matching conserve totals without reusing a line or receipt. | Journal balance enforced on every batch deposit posting. | `batch_matching_agrees_with_lean` and bank tests in [accounting.rs](../crates/books/src/accounting.rs) verify multi-receipt batch matching, duplicate/unbalanced rejection, and crash-safe unmatching. |
| Can a late entry change a closed month? | [Accounting](Accounting.lean) preserves earlier statements past a close cutoff. | [period.rs](../crates/erp-kernel/src/period.rs): period close finality and write permission (`PeriodState`). | SQLite (`TenantDb`), in-memory, and `JsonlSqliteStore` commit close boundary and checkpoint atomically with crash-recovery tests. |
| Can the next shop step start or pull units? | [ShopFloor](ShopFloor.lean) proves yield bounds, arbitrary-chain unit conservation, hold/send-ahead flush, remake monotonicity, and APS overlap bounds. | [op_flow.rs](../crates/erp-kernel/src/op_flow.rs): confirm, transfer, remake supply expansion, last transfer batch, and head/tail minute split (`ConfirmedOpSlot`, `TransferredOpSlot`, `ExpandedLotSupply`, `OverlapSplit`). | Wired into [ops](../crates/ops/src/transfer_ops.rs) and [mrp](../crates/mrp/src/aps_overlap.rs); 43-step `shop_floor_agrees_with_lean`, 6-case `aps_overlap_agrees_with_lean`, and randomized fuzzers in [op_flow_differential.rs](../crates/ops/tests/op_flow_differential.rs) and [aps_overlap_tests.rs](../crates/mrp/tests/aps_overlap_tests.rs). |
| Which intercompany balances cancel? | [Group](Group.lean) reconciles FX gains and restricts elimination to reciprocal partners. | [consolidation.rs](../crates/erp-kernel/src/consolidation.rs): signed reciprocal offset bounded by smaller magnitude (`EliminationOffset`). | 50 three-company examples and 4 FX positions in [finance/tests/group/mod.rs](../crates/finance/tests/group/mod.rs). |
| How much can we bill, collect, or absorb in WIP? | [Operations](Operations.lean) bounds order fulfillment, billing limits, payment collection, and work order cost variance. | Journal balance enforced on every posting. | Purchasing, sales, and production `agrees_with_lean` harnesses in `bomcad-procure`, `bomcad-sales`, and `bomcad-ops`. |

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

# Full check: also runs all 12 agrees_with_lean harnesses and 5 differential fuzzers
python3 scripts/verify_kernel.py --with-rust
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
