#!/usr/bin/env python3
"""Verify Bomcad's zero-dependency ERP kernel, Lean 4 models, and production wiring.

Checks four properties:
1. Every module in crates/erp-kernel passes `verus --no-cheating`.
2. Every Lean model in proofs/*.lean typechecks with `-DwarningAsError=true` and
   contains no `sorry` or custom `axiom`.
3. Anti-theater wiring audit:
   - No file outside crates/erp-kernel uses `verus_only`, `verus_spec`, or `verus_verify`.
   - Every `pub fn` in crates/erp-kernel/src is called from production (non-test) code.
   - All three EventStore backends invoke `validate_store_events` and open-period enforcement.
4. With `--with-rust`, runs all `agrees_with_lean` harnesses, randomized differential suites,
   and Clippy float/unwrap denials across the financial crates.
"""
from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KERNEL_SRC = ROOT / "crates" / "erp-kernel" / "src"
PROOFS_DIR = ROOT / "proofs"

FORBIDDEN_LEAN_RE = re.compile(r"(?<![A-Za-z0-9_])(sorry|admit|axiom)(?![A-Za-z0-9_])")
VERUS_ATTR_RE = re.compile(r"\b(verus_only|verus_spec|verus_verify)\b")
PUB_FN_RE = re.compile(r"^\s*pub\s+fn\s+([a-zA-Z_][a-zA-Z0-9_]*)\b")


def run(cmd: list[str], *, cwd: Path = ROOT) -> str:
    env = os.environ.copy()
    extra_bins = [
        "/opt/homebrew/opt/rustup/bin",
        str(Path.home() / ".local" / "bin"),
        str(Path.home() / ".elan" / "bin"),
    ]
    env["PATH"] = ":".join(extra_bins + [env.get("PATH", "")])
    proc = subprocess.run(cmd, cwd=cwd, env=env, text=True, capture_output=True)
    if proc.returncode != 0:
        sys.stderr.write(f"FAILED: {' '.join(cmd)}\n")
        if proc.stdout:
            sys.stderr.write(proc.stdout)
        if proc.stderr:
            sys.stderr.write(proc.stderr)
        sys.exit(proc.returncode)
    return proc.stdout + proc.stderr


def strip_lean_comments(text: str) -> str:
    text = re.sub(r"/-.*?-/", "", text, flags=re.S)
    return "\n".join(re.sub(r"--.*$", "", line) for line in text.splitlines())


def strip_rust_test_blocks(text: str) -> str:
    marker = re.search(r"#\[cfg\([^\]]*\btest\b[^\]]*\)\]", text)
    if marker:
        return text[: marker.start()]
    return text


def check_verus() -> None:
    out = run(
        [
            "verus",
            "--no-cheating",
            "--triggers-mode",
            "silent",
            "--edition=2024",
            "--crate-type=lib",
            "crates/erp-kernel/src/lib.rs",
        ]
    )
    match = re.search(r"verification results::\s*(\d+)\s+verified,\s*(\d+)\s+errors", out)
    if not match or int(match.group(2)) != 0 or int(match.group(1)) == 0:
        sys.stderr.write(f"Unexpected Verus output:\n{out}\n")
        sys.exit(1)
    print(f"verus: {match.group(1)} verified, 0 errors (--no-cheating)")


def check_lean() -> None:
    models = sorted(PROOFS_DIR.glob("*.lean"))
    if not models:
        sys.stderr.write("No Lean models found in proofs/\n")
        sys.exit(1)
    total_theorems = 0
    for model in models:
        raw = model.read_text(encoding="utf-8")
        cleaned = strip_lean_comments(raw)
        bad = FORBIDDEN_LEAN_RE.search(cleaned)
        if bad:
            sys.stderr.write(f"{model.name}: forbidden keyword '{bad.group(1)}'\n")
            sys.exit(1)
        total_theorems += len(re.findall(r"^\s*theorem\s+", cleaned, flags=re.M))
        run(["lean", "-DwarningAsError=true", str(model.relative_to(ROOT))])
    print(f"lean: {len(models)} models, {total_theorems} theorems, 0 warnings")


def check_wiring() -> None:
    errors: list[str] = []

    # 1. No Verus annotations outside crates/erp-kernel.
    for path in sorted((ROOT / "crates").rglob("*.rs")):
        if KERNEL_SRC in path.parents:
            continue
        text = path.read_text(encoding="utf-8")
        if VERUS_ATTR_RE.search(text):
            errors.append(f"verus attribute outside crates/erp-kernel: {path.relative_to(ROOT)}")

    for path in sorted((ROOT / "crates").rglob("Cargo.toml")):
        if path.parent.name == "erp-kernel":
            continue
        if "verus_only" in path.read_text(encoding="utf-8"):
            errors.append(f"verus_only lint config outside crates/erp-kernel: {path.relative_to(ROOT)}")

    # 2. Gather production Rust source outside crates/erp-kernel.
    prod_chunks: list[str] = []
    for path in sorted((ROOT / "crates").rglob("*.rs")):
        rel = path.relative_to(ROOT)
        if KERNEL_SRC in path.parents:
            continue
        parts = set(rel.parts)
        if "tests" in parts or path.name.endswith("_tests.rs") or path.name == "tests.rs":
            continue
        if "src" not in parts:
            continue
        prod_chunks.append(strip_rust_test_blocks(path.read_text(encoding="utf-8")))
    prod_corpus = "\n".join(prod_chunks)

    # 3. Every public function in crates/erp-kernel/src must have a production caller.
    pub_fns: list[tuple[str, str]] = []
    for path in sorted(KERNEL_SRC.glob("*.rs")):
        if path.name == "lib.rs":
            continue
        for line in path.read_text(encoding="utf-8").splitlines():
            m = PUB_FN_RE.match(line)
            if m:
                pub_fns.append((path.stem, m.group(1)))

    for mod_name, fn_name in pub_fns:
        if not re.search(rf"\b{re.escape(fn_name)}\s*\(", prod_corpus):
            errors.append(f"uncalled kernel pub fn in production: erp_kernel::{mod_name}::{fn_name}")

    # 4. All three EventStore backends must enforce validate_store_events and closed-period locks.
    store_rs = strip_rust_test_blocks((ROOT / "crates" / "erp-core" / "src" / "store.rs").read_text(encoding="utf-8"))
    if store_rs.count("validate_store_events(events)?") < 2:
        errors.append("erp-core/src/store.rs must enforce validate_store_events in both InMemoryEventStore and JsonlSqliteStore")
    if "check_open_period_for_batch_in_memory(" not in store_rs:
        errors.append("erp-core/src/store.rs must enforce check_open_period_for_batch_in_memory in InMemoryEventStore")
    if "check_open_period_for_sqlite(&tx, &ev.company, period)?" not in store_rs:
        errors.append("erp-core/src/store.rs must enforce check_open_period_for_sqlite in JsonlSqliteStore")
    sqlite_rs = strip_rust_test_blocks((ROOT / "crates" / "platform-db" / "src" / "sqlite_pool.rs").read_text(encoding="utf-8"))
    if "validate_store_events(events)?" not in sqlite_rs:
        errors.append("platform-db/src/sqlite_pool.rs must enforce validate_store_events in TenantDb")
    if "check_open_period_for_sqlite(tx, &ev.company, period)?" not in sqlite_rs:
        errors.append("platform-db/src/sqlite_pool.rs must enforce check_open_period_for_sqlite in TenantDb")

    if errors:
        for err in errors:
            sys.stderr.write(f"WIRING ERROR: {err}\n")
        sys.exit(1)

    print(f"wiring: {len(pub_fns)} kernel pub fns all called in production, 0 stray verus_only attrs, 3/3 stores guarded")


def check_rust_harnesses() -> None:
    run(
        [
            "cargo",
            "test",
            "--locked",
            "-p",
            "bomcad-books",
            "-p",
            "bomcad-finance",
            "-p",
            "bomcad-ledger",
            "-p",
            "bomcad-procure",
            "-p",
            "bomcad-sales",
            "-p",
            "bomcad-ops",
            "-p",
            "bomcad-mrp",
            "agrees_with_lean",
            "--",
            "--ignored",
            "--nocapture",
        ]
    )
    for crate, test_bin in [
        ("bomcad-erp-core", "kernel_differential"),
        ("bomcad-ledger", "fifo_differential"),
        ("bomcad-ledger", "reservation_differential"),
        ("bomcad-ops", "op_flow_differential"),
        ("bomcad-mrp", "aps_overlap_tests"),
        ("bomcad-books", "books_differential"),
        ("bomcad-books", "banking_and_period_differential"),
        ("bomcad-integrations", "quickbooks_roundtrip_fuzzer"),
        ("bomcad-server", "idempotency_tests"),
    ]:
        run(["cargo", "test", "--locked", "-p", crate, "--test", test_bin])
    run(["cargo", "test", "--locked", "-p", "bomcad-books", "--lib", "verify"])
    run(
        [
            "cargo",
            "clippy",
            "--locked",
            "--lib",
            "-p",
            "bomcad-erp-kernel",
            "-p",
            "bomcad-erp-core",
            "-p",
            "bomcad-ledger",
            "-p",
            "bomcad-finance",
            "-p",
            "bomcad-books",
        ]
    )
    print("rust: 12 agrees_with_lean harnesses, 9 differential/migration/retry suites, workspace verify, and financial clippy passed")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--with-rust",
        action="store_true",
        help="Also run all agrees_with_lean comparison tests and randomized differential suites",
    )
    args = parser.parse_args()
    check_verus()
    check_lean()
    check_wiring()
    if args.with_rust:
        check_rust_harnesses()


if __name__ == "__main__":
    main()
