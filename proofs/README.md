# Verifying business rules

## Run the proofs

Use [Verus](https://github.com/verus-lang/verus/releases) `0.2026.12.13.c2ee748`
with Rust `1.100.1` installed through rustup and [Lean](https://github.com/leanprover/lean4/releases) `4.37.1`.
Run either proof from the repository root.

```sh
lean -DwarningAsError=true proofs/Checks.lean
verus --no-cheating --edition=2024 --crate-type=lib proofs/lib.rs
```

Verification runs on demand. Cargo omits the proof annotations and uses the
usual Rust toolchain.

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

**Database tests** exercise the [Books operations](../crates/books/src/checks/tests/void.rs)
that connect these rules. They interrupt writes, reopen SQLite, compare the
register with balances and pit two writers against each other. Mapping records
to proof inputs, the SQLite transaction and the correspondence between Lean
and Rust are tested outside the proofs.

```sh
cargo test -p bomcad-books --lib checks::tests::void::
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
the algorithm and include when it may reject an input. Import the production
Rust file by path in a proof module and register that module in [lib.rs](lib.rs).
Check that the proof fails for the wrong result in a temporary copy. Test the
inputs and outputs at the public API where the business rule is visible.
