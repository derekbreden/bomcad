#!/usr/bin/env python3
"""On-demand mutation check for Bomcad's outer-shell choke points.

Applies one surgical guard mutation at a time across the production boundary files
(`erp-core/src/store.rs`, `erp-core/src/accounting.rs`, `platform-db/src/sqlite_pool.rs`,
`ledger/src/service.rs`, `books/src/builds_sales.rs`, `books/src/banking.rs`,
`ops/src/engine.rs`), runs the targeted test suite, asserts that the mutant fails
(is killed), and restores the original file unconditionally in a `finally` block.
"""
from __future__ import annotations

import os
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


@dataclass(frozen=True)
class Mutant:
    name: str
    rel_path: str
    target: str
    replacement: str
    test_cmd: tuple[str, ...]


MUTANTS: list[Mutant] = [
    Mutant(
        name="store_mem_skip_validate",
        rel_path="crates/erp-core/src/store.rs",
        target="        validate_store_events(events)?;\n        let mut g = self",
        replacement="        let mut g = self",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="store_mem_skip_period_lock",
        rel_path="crates/erp-core/src/store.rs",
        target="        check_open_period_for_batch_in_memory(&g.events, events, &g.seen)?;\n        Ok(g.append(events))",
        replacement="        Ok(g.append(events))",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="store_jsonl_skip_validate",
        rel_path="crates/erp-core/src/store.rs",
        target="        validate_store_events(events)?;\n        let has_journal_events =",
        replacement="        let has_journal_events =",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="store_jsonl_skip_period_lock",
        rel_path="crates/erp-core/src/store.rs",
        target="                if !exists {\n                    check_open_period_for_sqlite(&tx, &ev.company, period)?;\n                }",
        replacement="                if !exists {\n                    let _ = (&tx, &ev.company, period);\n                }",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="store_stock_allow_zero_qty",
        rel_path="crates/erp-core/src/store_invariants.rs",
        target="        if is_forward_qty_movement {\n            if base_qty <= Decimal::ZERO {",
        replacement="        if is_forward_qty_movement {\n            if base_qty < Decimal::ZERO {",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="store_stock_allow_neg_value",
        rel_path="crates/erp-core/src/store_invariants.rs",
        target="            if total_value < Decimal::ZERO {\n                return Err(ErpError::Validation(format!(\n                    \"{} ({}) requires non-negative total_value",
        replacement="            if false {\n                return Err(ErpError::Validation(format!(\n                    \"{} ({}) requires non-negative total_value",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="store_period_break_sticky_close",
        rel_path="crates/erp-core/src/store_invariants.rs",
        target='    current.transition(requested, event_type == "period.reopened")',
        replacement="    current.transition(requested, true)",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="tenant_db_skip_validate",
        rel_path="crates/platform-db/src/sqlite_pool.rs",
        target="        bomcad_erp_core::validate_store_events(events)?;\n        let mut appended =",
        replacement="        let mut appended =",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="tenant_db_skip_period_lock",
        rel_path="crates/platform-db/src/sqlite_pool.rs",
        target="                if !exists {\n                    bomcad_erp_core::check_open_period_for_sqlite(tx, &ev.company, period)?;\n                }",
        replacement="                if !exists {\n                    let _ = (tx, &ev.company, period);\n                }",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="accounting_skip_functional_ccy_check",
        rel_path="crates/erp-core/src/accounting.rs",
        target="        let func = verify_decimal_sides(\n            &self.id,\n            self.lines\n                .iter()\n                .map(|l| (l.functional_currency, l.functional_debit, l.functional_credit)),\n            true,\n        )?;",
        replacement="        let func = verify_decimal_sides(\n            &self.id,\n            self.lines.iter().map(|l| (l.currency, l.debit, l.credit)),\n            false,\n        )?;",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential", "--test", "erp_core_tests"),
    ),
    Mutant(
        name="accounting_allow_negative_line",
        rel_path="crates/erp-core/src/accounting.rs",
        target="            if line.debit < Decimal::ZERO\n                || line.credit < Decimal::ZERO",
        replacement="            if false\n                && line.credit < Decimal::ZERO",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "kernel_differential"),
    ),
    Mutant(
        name="accounting_skip_decimal_overflow_check",
        rel_path="crates/erp-core/src/accounting.rs",
        target="        dec_totals[idx].0 = dec_totals[idx].0.checked_add(d).ok_or_else(|| {\n            ErpError::Validation(format!(\n                \"journal entry '{entry_id}' {kind_label}debit total numeric overflow in {ccy}\"\n            ))\n        })?;",
        replacement="        let _ = dec_totals[idx].0;",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-erp-core", "--test", "erp_core_tests"),
    ),
    Mutant(
        name="ledger_fifo_leak_penny",
        rel_path="crates/ledger/src/service.rs",
        target='            total_value = u128_to_dec(depletion.total_value(), val_scale, "FIFO total value")?;',
        replacement='            total_value = u128_to_dec(depletion.total_value(), val_scale, "FIFO total value")? + Decimal::new(1, 2);',
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-ledger", "--test", "fifo_differential"),
    ),
    Mutant(
        name="ledger_period_skip_transition",
        rel_path="crates/ledger/src/service.rs",
        target="    for ev in events {\n        status = bomcad_erp_core::apply_period_event(status, &ev.event_type, &ev.payload);\n    }",
        replacement="    for _ev in events {\n        status = PeriodStatus::Open;\n    }",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-ledger", "--test", "ledger_tests", "rt1_p0_01_ledger_enforces_closed_and_soft_closed_period_locks"),
    ),
    Mutant(
        name="books_deposit_silent_zero_clamp",
        rel_path="crates/books/src/builds_sales.rs",
        target="                    let replay = bomcad_erp_kernel::settlement::replay_recognitions(orig_u, &amts)\n                        .map_err(|_| {\n                            ErpError::Validation(format!(\n                                \"deposit '{}' recognitions exceed original deposit amount {}\",\n                                dep.deposit_id, dep.original_amount\n                            ))\n                        })?;\n                    dep.recognized_amount = deposit_u128_to_decimal(replay.recognized(), scale)?;\n                    dep.remaining_amount = deposit_u128_to_decimal(replay.remaining(), scale)?;",
        replacement="                    if let Ok(replay) = bomcad_erp_kernel::settlement::replay_recognitions(orig_u, &amts) {\n                        dep.recognized_amount = deposit_u128_to_decimal(replay.recognized(), scale)?;\n                        dep.remaining_amount = deposit_u128_to_decimal(replay.remaining(), scale)?;\n                    } else {\n                        dep.remaining_amount = Decimal::ZERO;\n                    }",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-books", "--test", "books_differential"),
    ),
    Mutant(
        name="books_banking_skip_batch_sum_check",
        rel_path="crates/books/src/banking/matching.rs",
        target="    if receipt_total != expected_deposit {\n        return Err(ErpError::Validation(format!(\n            \"selected {} undeposited receipts total {}",
        replacement="    if false {\n        return Err(ErpError::Validation(format!(\n            \"selected {} undeposited receipts total {}",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-books", "--test", "banking_and_period_differential"),
    ),
    Mutant(
        name="ops_skip_scrap_op_flow",
        rel_path="crates/ops/src/engine.rs",
        target="        let (confirmed_scrap_slot, _) =\n            self.validate_confirm_op_flow(order, input.seq, Decimal::ZERO, input.scrap_qty)?;\n        debug_assert_eq!(confirmed_scrap_slot.slot().seq, input.seq);",
        replacement="        let _ = (order, input.seq, input.scrap_qty);",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-ops", "--test", "op_flow_differential"),
    ),
    Mutant(
        name="ops_skip_confirm_op_flow",
        rel_path="crates/ops/src/engine.rs",
        target="        let (confirmed_slot, next_seq_opt) =\n            self.validate_confirm_op_flow(order, input.seq, input.good_qty, input.scrap_qty)?;",
        replacement="        let (confirmed_slot, next_seq_opt): (crate::op_flow::ConfirmedOpSlot, Option<u32>) = match self.validate_confirm_op_flow(order, input.seq, input.good_qty, input.scrap_qty) { Ok(v) => v, Err(_) => return Ok(self.recompute_order_metrics(work_order_id)) };",
        test_cmd=("cargo", "test", "--locked", "-p", "bomcad-ops", "--test", "op_flow_differential"),
    ),
]


def run_cmd(cmd: tuple[str, ...]) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env["PATH"] = f"/opt/homebrew/opt/rustup/bin:{Path.home() / '.local' / 'bin'}:{env.get('PATH', '')}"
    return subprocess.run(cmd, cwd=ROOT, env=env, text=True, capture_output=True)


def main() -> None:
    survived: list[str] = []
    unmatched: list[str] = []

    for m in MUTANTS:
        path = ROOT / m.rel_path
        original = path.read_text(encoding="utf-8")
        count = original.count(m.target)
        if count != 1:
            unmatched.append(f"{m.name} ({m.rel_path}: matched {count} times)")
            print(f"ERROR    {m.name}: target matched {count} times")
            continue

        before_reg = set(ROOT.glob("crates/**/*.proptest-regressions"))
        mutated = original.replace(m.target, m.replacement, 1)
        try:
            path.write_text(mutated, encoding="utf-8")
            proc = run_cmd(m.test_cmd)
        finally:
            path.write_text(original, encoding="utf-8")
            for reg in set(ROOT.glob("crates/**/*.proptest-regressions")) - before_reg:
                reg.unlink(missing_ok=True)

        combined = (proc.stdout or "") + "\n" + (proc.stderr or "")
        compile_err = (
            proc.returncode != 0
            and ("error[E" in combined or "could not compile `" in combined)
            and "test result: FAILED" not in combined
        )
        if proc.returncode == 0:
            survived.append(m.name)
            print(f"SURVIVED {m.name} ({m.rel_path})")
        elif compile_err:
            unmatched.append(f"{m.name} (compile error, not test kill)")
            print(f"COMPILE  {m.name} ({m.rel_path})")
        else:
            print(f"KILLED   {m.name}")

    print(f"\nSummary: {len(MUTANTS) - len(survived) - len(unmatched)}/{len(MUTANTS)} killed, {len(survived)} survived, {len(unmatched)} unmatched")
    if survived or unmatched:
        sys.exit(1)


if __name__ == "__main__":
    main()
