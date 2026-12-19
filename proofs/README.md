# Verifying business rules

## Guarantees

One $60 deposit on a $200 repair leaves **$140 due and $0 available**.
Checking only the invoice misses half the rule. The clerk taking the next
payment must see the same result from the deposit record.

**Lean** proves rules about independent models. **Verus** checks selected
functions compiled into Bomcad. **Tests** compare observable results for
specific histories. A blank proof entry (—) means there is no direct proof
of that kind for the rule.

| Decision | Lean model | Production Rust verified by Verus | Evidence and limits |
| --- | --- | --- | --- |
| Which line gets the last penny or unit? | — | Integer allocation and reconciliation | [Planning and costs](#planning-and-cost-allocations) depend on weights, ranking and decimal conversion supplied by callers. |
| Can this check be voided? | [Check histories](Checks.lean) preserve bank and bill balances and reject backdated overlap. | Void decision and order of entries in the posting | [35 check steps](#check-lifecycle) compare Books against Lean across issue, clear, unmatch, void, repeat and backdated overlap, alongside competing-writer and interrupted-posting tests. |
| How much of a vendor bill or credit remains? | [Payables](Payables.lean) bound spending and preserve net debt. | [Credit and payment settlement bounds](../crates/finance/src/settlement.rs) | [74 steps](#vendor-bills-credits-and-partial-payments) compare saved balances and rebuilt documents. Decimal scaling, FX rates and storage lie outside the Verus proof. |
| What was owed before the correction? | [Accounting](Accounting.lean) cancels a posting only on and after its reversal date. | — | [37 daily reports](../crates/books/src/accounting.rs) cross a month close and reopen the database before comparing. |
| Can the customer use this payment again? | Applying a credit preserves net debt. Spending a full advance exhausts it. | [Deposit allocation, availability and replay](../crates/books/src/builds_sales/deposit.rs) | [Books](../crates/books/src/accounting.rs) tests ownership, partial use, refunds, retries, reversals and stale invoice drafts. Identities, dates and decimal conversion come from stored records. |
| Which receipts are still waiting for the bank? | A deposit moves pending cash into the bank. One-to-one, split and batch matches conserve totals without reusing a line or part. | — | [Bank tests](../crates/books/src/accounting.rs) race two deposits and interrupt unmatching. Account checks, dates and storage lie outside the proof. |
| Can a late entry change a closed month? | Rejecting entries through the cutoff preserves earlier statements. | [Period transitions and permission to post](../crates/erp-core/src/calendar/period.rs) | [SQLite](../crates/platform-db/src/sqlite_pool.rs) and the [file event store](../crates/erp-core/src/store.rs) save the close boundary and checkpoint together. Tests interrupt saving closing balances, simulate mid-close crashes and try stale reversals. |
| What can the warehouse promise? | [Operations](Operations.lean) bounds whole units held, sold and issued. Arbitrary-length FIFO layer lists conserve quantity and cost. | — | [11 stock moves and 8 multi-layer FIFO moves](../crates/ledger/tests/ledger_tests.rs) cover four cost layers, rejected over-issues, returns and reversals. Fractional quantities and decimal rounding remain outside this model. |
| How much can we bill or collect? | Ordered, filled and billed quantities obey strict matching or an explicit advance limit. Payment cannot exceed the amount due. | — | [Purchasing](../crates/procure/tests/procurement_engine.rs) tries to bill beyond receipts. [Sales](../crates/sales/tests/multi_plant_atp_and_sd.rs) follows shipment, tax, cost and two receipts. Price and tax rules are inputs. |
| Where did the work order cost go? | Material, labor and machine cost equal finished goods, scrap and variance. | — | [One completed job](../crates/ops/tests/ops_lifecycle.rs) checks nine good units, one scrapped and zero work in progress. Rates and quantities are inputs. |
| Can the next shop step start or pull units? | [ShopFloor](ShopFloor.lean) bounds yield and transfers per step, conserves planned plus remake units across arbitrary chains, enforces inspection holds and send-ahead batches with short-lot flush, and bounds overlapped APS start and completion times. | [Operation flow confirm, transfer, hold, remake and chain invariants](../crates/ops/src/op_flow.rs) | [43 shop-floor steps](../crates/ops/tests/op_flow_tests.rs) compare `OpsEngine` and `op_flow` against Lean across two- and three-step chains, holds, short lots, remakes and event replay. Decimal scaling, finite calendar loading and storage lie outside the proofs. |
| What exchange gain remains after collection? | [Group](Group.lean) reconciles cash, carrying value and exchange gains through revaluation and settlement. | — | [Four positions](../crates/finance/tests/group/mod.rs) compare a euro invoice in dollars. The model takes rounded amounts and rates as given. |
| Which intercompany balances cancel? | Only reciprocal partners offset. The smaller magnitude bounds the adjustment, including credit notes. | [Choosing the signed amount](../crates/finance/src/elimination.rs) given the three comparisons | [50 three-company examples](../crates/finance/tests/group/mod.rs) compare the balance sheet and income statement. Partner identification, decimal comparisons and translation are tested separately. |
| Do two CAD parts clear, fit or cut into each other? | — | [Clearance verdict, travel cutoff and interval/box separation](../crates/fit/src/clearance.rs) | [Fit tests](../crates/fit/src/tests.rs) check 3D meshes, pulls and integer bounds. Verus proves verdict soundness, monotonicity, non-negativity and symmetry on orderings and integer intervals; triangle distance, boolean volumes and floating-point comparisons remain outside the proof. |

The accounting, stock and group examples illustrate the limits of a balanced total.

- Applying $40 of the repair deposit leaves $20 on that payment and $160 due.
  A separate $100 build deposit stays intact. Reversing the application restores
  $40 on the repair deposit from the reversal date.
- Two companies can both issue invoice 108. One can also receive vendor bill
  108. The [document list](../crates/platform-db/src/lib.rs) keeps the three
  balances separate through a payment, a receipt and a rebuild.
- A job costs $980. Its nine finished units carry $900, scrap carries $100
  and a $20 favorable variance accounts for the difference.
- A €100 invoice opens at $110 and is revalued at $114. Collecting €40 at
  $1.15 and €60 at $1.08 brings in $110.80. The final realized gain is $0.80
  and the unrealized gain is zero.
- If A bills B $100 and C owes A $100, the two entries stay open.
  A combined balance sheet with exactly two companies infers the other
  company for a sheet with no partner detail. With three or more companies,
  unassigned amounts stay open.

The transaction models assume that each accepted transaction has one durable outcome.
Tests inject write failures, race separate connections, reopen temporary
databases and rebuild projections for selected paths. Hardware power-loss
recovery, network delivery and equivalence of every Rust path to the models
remain unproved. SQLite, the in-memory store and the file event store save the
period boundary and checkpoint together; the file event store guards the
two-file commit with a durable undo record replayed on reopen.

## Run the proofs

Use [Verus](https://github.com/verus-lang/verus/releases) `0.2026.12.13.c2ee748`
with Rust `1.100.1` installed through rustup and [Lean](https://github.com/leanprover/lean4/releases) `4.37.1`.
Run the proofs from the repository root.

```sh
for model in proofs/*.lean; do lean -DwarningAsError=true "$model" || exit 1; done
verus --no-cheating --edition=2024 --crate-type=lib proofs/lib.rs
cargo test --locked -p bomcad-books -p bomcad-finance -p bomcad-ledger \
  -p bomcad-procure -p bomcad-sales -p bomcad-ops agrees_with_lean -- --ignored --nocapture
```

Verification runs on demand. Cargo omits the proof annotations and uses the
usual Rust toolchain. The six Lean models prove 87 theorems, Verus checks
98 verification conditions across eight production Rust modules, and ten
comparison tests run Lean to generate expected results. Run the database,
geometry and workflow tests separately.

```sh
cargo test --locked -p bomcad-books -p bomcad-finance -p bomcad-platform-db \
  -p bomcad-ledger -p bomcad-procure -p bomcad-sales -p bomcad-mes \
  -p bomcad-erp-core -p bomcad-ops -p bomcad-mrp -p bomcad-sap-bridge \
  -p bomcad-fit
cargo test --locked -p bomcad-server --test finance_routes_tests
```

## Vendor bills, credits and partial payments

A $100 bill has a $60 payment. These are separate choices for the remaining $40.

| Next action | Bill due | Unused credit | Net owed to vendor | Cash paid to date |
| --- | ---: | ---: | ---: | ---: |
| Apply a new $50 credit immediately (rejected) | $40 | $0 | $40 | $60 |
| Record a $50 credit for later | $40 | $50 | −$10 | $60 |
| Apply a new $25 credit immediately | $15 | $0 | $15 | $60 |
| Pay the balance | $0 | $0 | $0 | $100 |

The first request fails in full. The second succeeds because the credit can
remain available for another bill. The journal can balance in either case.
Checking the saved state after a rejected request distinguishes them.

[Lean](Payables.lean) proves these rules for any finite history in one vendor
account and currency, in minor units.

- Each bill's face amount equals the remaining bill plus payments and applied
  credits. Each credit's face amount equals its unused and applied parts.
- The net balance plus cash paid equals the face value of all bills less
  all credits issued. Applying an existing credit leaves
  that net balance unchanged.
- A cash payment and a new credit competing to settle the last amount due
  cannot both succeed. An exhausted credit cannot settle another bill.

The model assumes each request commits as a whole or leaves no change. It
models payment IDs and credit IDs. Two partial applications of an existing
credit are separate instructions. Vendor matching, dates, reversals, currency
conversion, storage and the correspondence with Rust are outside the proof.

[The comparison](../crates/books/src/purchasing/payables.rs) runs histories
generated by Lean against Books and Finance in temporary SQLite workspaces.
It checks individual bill and credit balances, cash, the payables account
and the document list after each step. It reopens each database and rebuilds
the list from saved events. Separate Rust tests interrupt the writes and
let two connections compete for the same bill or credit.

```sh
cargo test -p bomcad-books --lib purchasing::payables::
cargo test -p bomcad-books --lib purchasing::payables::agrees_with_lean -- --ignored --nocapture
```

## Check lifecycle

A $2,000 check pays two bills for $1,200 and $800 from an account with $50,000.
After an interruption the saved records must describe one of these outcomes.

| Register | Bank balance in Books | First bill due | Second bill due |
| --- | ---: | ---: | ---: |
| Issued | $48,000 | $0 | $0 |
| Voided | $50,000 | $1,200 | $800 |

**Lean** models [a history of checks](Checks.lean) independently of Rust. In minor
units, the balance plus the effect of all active checks is constant for the bank
and separately for each bill. The theorem covers any finite number of checks
and any finite history of issue, clear, unmatch and void attempts, including
retries and failed commits. Voiding restores only the amounts applied by that
check. A cleared check stays locked until unmatched.

The model takes the check amounts and bill applications as inputs. It assumes
one durable outcome per transaction. Its history tracks the effects of checks
on balances, excluding unrelated postings and bank activity.

**Verus** checks the [Rust decision and batch assembly](../crates/books/src/checks/lifecycle.rs).
Only an issued check on or after its issue date can post a void. A repeated
void with the same date and reason returns the recorded result. A posting
includes its journal reversal, each supplied payment reversal in order and
the register entry.

**Database and comparison tests** exercise the [Books operations](../crates/books/src/checks/tests/void.rs)
that connect these rules. They compare 35 check lifecycle steps from Lean
against temporary SQLite workspaces (reopening and rebuilding projections after
each scenario), interrupt writes, compare the register with balances and pit
two writers against each other. Mapping records to proof inputs, the SQLite
transaction and full equivalence between Lean and Rust remain outside the proofs.

```sh
cargo test -p bomcad-books --lib checks::tests::void::
cargo test -p bomcad-books --lib checks::tests::void::checks_agrees_with_lean -- --ignored --nocapture
```

## Planning and cost allocations

A balanced journal can still put a penny on the wrong line. Here is how
Bomcad divides $10 among three equal shares in order.

| Where the charge goes | First | Second | Third | What decides |
| --- | ---: | ---: | ---: | --- |
| Receipt lines | **$3.34** | $3.33 | $3.33 | The first line wins a three-way tie. |
| Inventory layers | $3.33 | **$3.34** | $3.33 | The running cost through two layers rounds to $6.67. |

Different weights can tie too. For $10 of freight split by 10 kg, 1 kg and 1 kg,
the exact shares are 833⅓, 83⅓ and 83⅓ cents. The 10 kg line wins the tie.
The receipt shows **$8.34, $0.83 and $0.83**.

Verus loads the same [integer operations](../crates/erp-core/src/allocation/reconcile.rs)
as Cargo. The [specifications](allocation.rs) describe the required results with
unbounded integers.

Every successful split preserves the total and produces one nonnegative
share per input to the integer operation.

| Operation | Input to the proof | Guarantee |
| --- | --- | --- |
| Whole planning quantities and receipt charges | Whole parts in descending fractional order | Each leftover unit goes to a different line, in order. For correctly ranked fractions, two rounding errors can differ by a full unit only on a tie. |
| Fractional planning quantities | Rounded shares in priority order | The earliest eligible shares absorb the difference, including any precision finer than a millionth. A deduction stops at zero and continues on the next line. |
| Inventory layers and subcontract fees | For each running cost, its whole part and how the remainder compares with half a minor unit | Every running sum is within half a minor unit of the exact cost. Exact halves go to even totals. Decreasing rounded totals or a wrong final total return an error. |

The [weight calculations](../crates/erp-core/src/allocation/mod.rs) supply those
inputs. Decimal conversion, arbitrary-precision division, ranking, eligibility
and posting are outside the proof. Receipt ties favor the larger allocation
metric, then the higher line value, then the lower purchase order line number.
Planning ties follow input priority. Exercise these boundaries through Cargo.

```sh
cargo test -p bomcad-erp-core -p bomcad-mrp -p bomcad-procure -p bomcad-ledger -p bomcad-sap-bridge
```

## Adding a rule

Start with a wrong result that still balances. State the rule independently of
the algorithm and include when it may reject an input. For a Lean model, run
the same examples against the public Rust operations. For Verus, import the
production Rust file by path and register the proof module in [lib.rs](lib.rs).
Check that the proof fails for the wrong result in a temporary copy. Test the
inputs and outputs at the public API where the business rule is visible.
