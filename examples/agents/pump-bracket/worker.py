#!/usr/bin/env python3
"""Bounded, offline reference agent worker for the Pump Mount bracket (PM-0003).

Pure Python 3 standard library only — zero third-party packages and zero LLM keys.

Safety and architectural invariants:
  - Polls ``GET /api/v2/tenants/<tenant>/proposals?area=engineering&status=draft``
    via the authenticated ``ProposalBus`` HTTP API (stdlib ``urllib.request``).
  - Parses only bounded foot-thickness requests (``FOOT_T`` in ``[2.0, 12.0]`` mm)
    and safely declines out-of-scope or out-of-bounds prompts without mutating
    project files or queue state.
  - Copies ``<project>`` (excluding ``.bomcad/``) into ``tempfile.TemporaryDirectory()``,
    updates ``FOOT_T`` in the temp copy of ``pump_mount.py``, and regenerates CAD,
    STL, and PDF via ``python3 -I pump_mount.py`` inside the temp directory.
  - Slices ``cad/bracket.stl`` offline with BambuStudio CLI inside ``<temp>``
    (``--datadir``, absolute ``--outputdir``, ``cwd="<temp>/out"``) so
    ``result.json`` never pollutes the repo root, falling back cleanly to
    ``slice.status = "unmeasured"`` if BambuStudio is absent.
  - Measures real Fit, Slice, and Cost evidence via ``bomcad --no-daemon --json``
    against the isolated temp workspace vs baseline ``<project>``.
  - Stages a verified ``eco_proposal`` through ``POST /api/v2/tenants/<tenant>/proposals``
    using a read-only ``Role::Agent`` bearer token (human approval remains required).
  - Never modifies any operator source file in the project workspace
    (verified by before/after SHA-256 checksums of all non-``.bomcad/`` files).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any, Callable

# Allow direct execution (`python3 examples/agents/pump-bracket/worker.py`) as well
# as `unittest discover -s examples/agents/pump-bracket`.
_THIS_DIR = Path(__file__).resolve().parent
if str(_THIS_DIR) not in sys.path:
    sys.path.insert(0, str(_THIS_DIR))

import presets  # noqa: E402

DEFAULT_PART_ID = "PM-0003"
DEFAULT_ASSEMBLY_ID = "PM-0001"
DEFAULT_FILAMENT_PART_ID = "PM-0008"
DEFAULT_AGENT_NAME = "pump-bracket-worker"

MIN_FOOT_T_MM = 2.0
MAX_FOOT_T_MM = 12.0
PURGE_ALLOWANCE_G = 0.19

AFFECTED_FILES = [
    "pump_mount.py",
    "cad/pump-mount.mesh",
    "cad/bracket.stl",
    "prints/bracket.gcode.3mf",
    "parts.json",
    "docs/assembly.pdf",
]

# Authoritative schema allowlists matching the unified ProposalBus (`POST /api/v2/tenants/{tenant}/proposals`).
PROPOSAL_KEYS = frozenset(
    {"agent_name", "summary", "rationale", "affected_files", "fit", "slice", "cost"}
)
FIT_KEYS = frozenset(
    {"status", "summary", "min_clearance_mm", "target_range_mm", "interference_mm3", "pairs"}
)
FIT_PAIR_KEYS = frozenset({"a", "b", "gap_mm", "state"})
SLICE_KEYS = frozenset(
    {
        "status",
        "summary",
        "printer",
        "material",
        "layers",
        "print_time_minutes",
        "filament_grams",
        "slice_fresh",
    }
)
COST_KEYS = frozenset(
    {
        "status",
        "summary",
        "currency",
        "current_unit_cost",
        "proposed_unit_cost",
        "delta_unit_cost",
        "tooling_cost",
        "lead_time_days",
        "notes",
    }
)

FIT_STATUSES = frozenset(
    {"pass", "fits", "tight", "loose", "fail", "cuts", "warn", "unmeasured", "not_applicable"}
)
SLICE_STATUSES = frozenset(
    {"pass", "current", "stale", "warn", "fail", "unmeasured", "not_applicable"}
)
COST_STATUSES = frozenset(
    {"pass", "within_budget", "warn", "over_budget", "fail", "unmeasured", "not_applicable"}
)

_FOOT_T_LINE_RE = re.compile(r"(?m)^(FOOT_T\s*=\s*)([0-9]+(?:\.[0-9]+)?)(\s*(?:#.*)?)$")

# Bounded intent & rejection patterns.
_FOOT_DOMAIN_RE = re.compile(r"\b(?:foot_t|foot(?:\s+thickness)?|bracket\s+foot)\b", re.IGNORECASE)
_UNSUPPORTED_UNIT_RE = re.compile(
    r"(?:\d+(?:\.\d+)?)\s*(?:inches|inch|in\b|cm\b|ft\b|feet|%|percent\b|deg\b|degrees?\b)",
    re.IGNORECASE,
)
_OUT_OF_SCOPE_ACTION_RE = re.compile(
    r"\b(?:"
    r"(?:change|modify|alter|resize|widen|narrow|shorten|lengthen|move|shift|delete|remove|replace|switch|convert|drill|tap|add|cut)\s+"
    r"(?:(?:the|an?|extra|more|new|additional|two|four|\d+)\s+){0,3}"
    r"(?:mounting\s+)?(?:pump|cover|base\s+plate|upright|screws?|fasteners?|slots?|ventilation|holes?|bore|counterbore|spindle|material|filament|color|colour|printer|nozzle)"
    r"|switch\s+(?:material|filament)\s+to"
    r"|change\s+to\s+(?:pla|abs|asa|nylon|alu(?:min(?:i)?um)?|steel|brass|copper)"
    r"|(?:run|exec|execute|eval)\s+(?:shell|bash|sh|command|script|rm\b|curl\b)"
    r"|/etc/passwd|\.\./"
    r")\b",
    re.IGNORECASE,
)

_MM_UNIT = r"(?:mm|millimet(?:er|re)s?)"
_NUM = r"(-?\d+(?:\.\d+)?)"
_FROM_TO_RE = re.compile(
    rf"\bfrom\s+{_NUM}\s*{_MM_UNIT}?\s+to\s+{_NUM}\s*{_MM_UNIT}?\b",
    re.IGNORECASE,
)
_ASSIGN_FOOT_T_RE = re.compile(
    rf"\bfoot_t\s*(?:=|to)\s*{_NUM}\s*{_MM_UNIT}?\b",
    re.IGNORECASE,
)
_SET_TO_RE = re.compile(
    rf"\b(?:to|at|equals?)\s+{_NUM}\s*{_MM_UNIT}\b",
    re.IGNORECASE,
)
_DELTA_INC_RE = re.compile(
    rf"\b(?:thicken|increase|grow|add|raise|bump)(?:[\w\s]{{0,32}}?)\s+by\s+{_NUM}\s*{_MM_UNIT}\b",
    re.IGNORECASE,
)
_DELTA_DEC_RE = re.compile(
    rf"\b(?:thin|decrease|reduce|shrink|lower|cut)(?:[\w\s]{{0,32}}?)\s+by\s+{_NUM}\s*{_MM_UNIT}\b",
    re.IGNORECASE,
)
_MAKE_FOOT_MM_RE = re.compile(
    rf"\bfoot(?:\s+thickness)?\s+(?:of\s+|at\s+)?{_NUM}\s*{_MM_UNIT}\b",
    re.IGNORECASE,
)
_MM_FOOT_RE = re.compile(
    rf"\b{_NUM}\s*{_MM_UNIT}\s+(?:thick\s+)?(?:bracket\s+)?foot\b",
    re.IGNORECASE,
)
_BUDGET_UNDER_RE = re.compile(
    r"\b(?:under|below|max(?:imum)?(?:\s+unit)?\s+cost|<=)\s*\$?\s*(\d+(?:\.\d+)?)\b",
    re.IGNORECASE,
)
_DELTA_UNDER_RE = re.compile(
    r"\b(?:max(?:imum)?\s+delta|cost\s+increase\s+(?:under|<=))\s*\$?\s*(\d+(?:\.\d+)?)\b",
    re.IGNORECASE,
)


@dataclass(frozen=True)
class ParsedFootRequest:
    """Result of parsing an operator revision prompt against bounded rules."""

    accepted: bool
    target_mm: float | None = None
    stated_from_mm: float | None = None
    max_unit_cost_usd: float | None = None
    max_delta_cost_usd: float | None = None
    reason: str = ""


@dataclass(frozen=True)
class WorkOutcome:
    """Outcome of handling one pending revision request."""

    request_id: str
    part_id: str
    version: int
    status: str  # "proposed" | "declined" | "error"
    reason: str
    target_mm: float | None = None
    proposal_id: str | None = None
    proposal_digest: str | None = None


def format_mm_literal(value: float) -> str:
    """Format a float cleanly for Python source (e.g. 6.0, 5.5, 4.25)."""
    text = f"{value:.4f}".rstrip("0")
    if text.endswith("."):
        text += "0"
    return text


def parse_foot_thickness_request(
    prompt: str,
    constraints: str = "",
    current_foot_t: float = 4.0,
) -> ParsedFootRequest:
    """Parse a bounded PM-0003 bracket foot-thickness prompt safely (zero LLM).

    Accepts targets strictly within ``[2.0, 12.0]`` mm and safely declines
    unrelated prompts, unsupported units, no-ops, or out-of-range targets.
    """
    text = (prompt or "").strip()
    if not text:
        return ParsedFootRequest(accepted=False, reason="Empty revision prompt.")

    if _OUT_OF_SCOPE_ACTION_RE.search(text):
        return ParsedFootRequest(
            accepted=False,
            reason=(
                "Prompt requests changes outside bounded scope "
                "(this worker only adjusts PM-0003 bracket foot thickness FOOT_T)."
            ),
        )

    if not _FOOT_DOMAIN_RE.search(text):
        return ParsedFootRequest(
            accepted=False,
            reason=(
                "Prompt does not reference bracket foot thickness (FOOT_T); "
                "declining out-of-scope request."
            ),
        )

    if _UNSUPPORTED_UNIT_RE.search(text):
        return ParsedFootRequest(
            accepted=False,
            reason="Unsupported unit in prompt; specify bracket foot thickness in millimetres (mm).",
        )

    stated_from: float | None = None
    target: float | None = None

    m = _FROM_TO_RE.search(text)
    if m:
        stated_from = float(m.group(1))
        target = float(m.group(2))
    else:
        m = _ASSIGN_FOOT_T_RE.search(text)
        if m:
            target = float(m.group(1))
        else:
            m = _DELTA_INC_RE.search(text)
            if m:
                delta = float(m.group(1))
                if delta <= 0:
                    return ParsedFootRequest(
                        accepted=False,
                        reason="Relative foot-thickness increment must be positive.",
                    )
                target = round(current_foot_t + delta, 4)
            else:
                m = _DELTA_DEC_RE.search(text)
                if m:
                    delta = float(m.group(1))
                    if delta <= 0:
                        return ParsedFootRequest(
                            accepted=False,
                            reason="Relative foot-thickness reduction must be positive.",
                        )
                    target = round(current_foot_t - delta, 4)
                else:
                    for pattern in (_SET_TO_RE, _MAKE_FOOT_MM_RE, _MM_FOOT_RE):
                        m = pattern.search(text)
                        if m:
                            target = float(m.group(1))
                            break

    if target is None or not math.isfinite(target):
        return ParsedFootRequest(
            accepted=False,
            reason=(
                "Could not determine an unambiguous target foot thickness in mm "
                "(e.g. 'thicken bracket foot from 4 mm to 6 mm')."
            ),
        )

    if target < MIN_FOOT_T_MM or target > MAX_FOOT_T_MM:
        return ParsedFootRequest(
            accepted=False,
            target_mm=target,
            stated_from_mm=stated_from,
            reason=(
                f"Requested foot thickness {target:.2f} mm is outside bounded range "
                f"[{MIN_FOOT_T_MM:.1f}, {MAX_FOOT_T_MM:.1f}] mm."
            ),
        )

    if abs(target - current_foot_t) < 1e-6:
        return ParsedFootRequest(
            accepted=False,
            target_mm=target,
            stated_from_mm=stated_from,
            reason=f"Bracket foot thickness is already {current_foot_t:.2f} mm; no change required.",
        )

    combined_constraints = f"{text}\n{constraints or ''}"
    max_unit_cost: float | None = None
    max_delta_cost: float | None = None
    bm = _BUDGET_UNDER_RE.search(combined_constraints)
    if bm:
        max_unit_cost = float(bm.group(1))
    dm = _DELTA_UNDER_RE.search(combined_constraints)
    if dm:
        max_delta_cost = float(dm.group(1))

    return ParsedFootRequest(
        accepted=True,
        target_mm=round(target, 4),
        stated_from_mm=stated_from,
        max_unit_cost_usd=max_unit_cost,
        max_delta_cost_usd=max_delta_cost,
        reason=f"Parsed bounded foot thickness change: {current_foot_t:.2f} mm -> {target:.2f} mm.",
    )


def read_current_foot_thickness(pump_mount_py: Path) -> float:
    """Read the current ``FOOT_T`` float literal from ``pump_mount.py`` without executing it."""
    text = Path(pump_mount_py).read_text(encoding="utf-8")
    matches = list(_FOOT_T_LINE_RE.finditer(text))
    if len(matches) != 1:
        raise ValueError(
            f"Expected exactly 1 top-level FOOT_T assignment in {pump_mount_py}, found {len(matches)}."
        )
    return float(matches[0].group(2))


def rewrite_foot_thickness(pump_mount_py: Path, new_foot_t: float) -> float:
    """Update ``FOOT_T`` inside a temp copy of ``pump_mount.py``; return the previous value."""
    path = Path(pump_mount_py)
    text = path.read_text(encoding="utf-8")
    matches = list(_FOOT_T_LINE_RE.finditer(text))
    if len(matches) != 1:
        raise ValueError(
            f"Expected exactly 1 top-level FOOT_T assignment in {path}, found {len(matches)}."
        )
    old_val = float(matches[0].group(2))
    literal = format_mm_literal(new_foot_t)
    updated = _FOOT_T_LINE_RE.sub(rf"\g<1>{literal}\g<3>", text, count=1)
    path.write_text(updated, encoding="utf-8")
    return old_val


def copy_project_isolated(project_dir: Path, dest_dir: Path) -> Path:
    """Copy ``project_dir`` into ``dest_dir``, strictly excluding ``.bomcad/``."""
    src = Path(project_dir).resolve()
    dst = Path(dest_dir).resolve()

    def _ignore(_cur: str, names: list[str]) -> set[str]:
        return {n for n in names if n in (".bomcad", ".git", "__pycache__", ".DS_Store")}

    shutil.copytree(src, dst, ignore=_ignore, symlinks=False)
    return dst


def snapshot_source_digests(project_dir: Path) -> dict[str, str]:
    """Return relative-path -> SHA-256 digests of every file outside ``.bomcad/``."""
    root = Path(project_dir).resolve()
    digests: dict[str, str] = {}
    for cur_dir, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in (".bomcad", ".git", "__pycache__"))
        for fname in sorted(filenames):
            full = Path(cur_dir) / fname
            if full.is_symlink() or not full.is_file():
                continue
            rel = full.relative_to(root).as_posix()
            h = hashlib.sha256()
            with full.open("rb") as fh:
                for chunk in iter(lambda: fh.read(65536), b""):
                    h.update(chunk)
            digests[rel] = h.hexdigest()
    return digests


def _repo_root_hint() -> Path:
    # examples/agents/pump-bracket/worker.py -> repo root is 3 parents up.
    return _THIS_DIR.parent.parent.parent


def find_binary(
    name: str,
    explicit: str | Path | None = None,
    env_var: str | None = None,
) -> Path:
    """Locate the ``bomcad`` CLI binary cleanly without hardcoded user paths."""
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    if env_var and os.environ.get(env_var):
        candidates.append(Path(os.environ[env_var]))
    repo = _repo_root_hint()
    candidates.append(repo / "target" / "release" / name)
    candidates.append(repo / "target" / "debug" / name)
    which = shutil.which(name)
    if which:
        candidates.append(Path(which))

    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand.resolve()

    raise FileNotFoundError(
        f"Could not locate executable '{name}'. Build it or pass --{name}-bin / set {env_var}."
    )


def _clean_subprocess_env() -> dict[str, str]:
    env: dict[str, str] = {}
    for key in ("PATH", "HOME", "TMPDIR", "LANG", "LC_ALL", "SYSTEMROOT"):
        if key in os.environ:
            env[key] = os.environ[key]
    return env


def run_json_cli(
    cmd: list[str],
    *,
    cwd: Path | None = None,
    allowed_returncodes: tuple[int, ...] = (0,),
    timeout_seconds: int = 120,
    runner: Callable[..., subprocess.CompletedProcess[str]] | None = None,
) -> tuple[int, dict[str, Any]]:
    """Run a CLI tool expecting a single JSON object on stdout."""
    exec_fn = runner or subprocess.run
    proc = exec_fn(
        cmd,
        cwd=str(cwd) if cwd else None,
        env=_clean_subprocess_env(),
        capture_output=True,
        text=True,
        timeout=timeout_seconds,
        check=False,
    )
    stdout = (proc.stdout or "").strip()
    stderr = (proc.stderr or "").strip()
    if proc.returncode not in allowed_returncodes:
        detail = stderr or stdout or f"exit status {proc.returncode}"
        raise RuntimeError(f"Command {' '.join(cmd)} failed ({proc.returncode}): {detail}")
    try:
        payload = json.loads(stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"Command {' '.join(cmd)} returned invalid JSON: {exc}; stdout={stdout[:240]!r}"
        ) from exc
    if not isinstance(payload, dict):
        raise RuntimeError(f"Command {' '.join(cmd)} returned non-object JSON.")
    return proc.returncode, payload


def run_pump_mount_generator(
    temp_workspace: Path,
    *,
    python_exe: str | None = None,
    timeout_seconds: int = 60,
    runner: Callable[..., subprocess.CompletedProcess[str]] | None = None,
) -> None:
    """Execute ``python3 -I pump_mount.py`` inside ``temp_workspace``."""
    exe = python_exe or sys.executable
    exec_fn = runner or subprocess.run
    proc = exec_fn(
        [exe, "-I", "pump_mount.py"],
        cwd=str(temp_workspace),
        env=_clean_subprocess_env(),
        capture_output=True,
        text=True,
        timeout=timeout_seconds,
        check=False,
    )
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout or "").strip()
        raise RuntimeError(f"pump_mount.py failed with exit {proc.returncode}: {detail}")

    for rel in ("cad/pump-mount.mesh", "cad/bracket.stl", "docs/assembly.pdf"):
        out_path = temp_workspace / rel
        if not out_path.is_file() or out_path.stat().st_size == 0:
            raise RuntimeError(f"Expected regenerated artifact missing or empty: {rel}")


def update_temp_parts_filament_grams(
    parts_json_path: Path,
    measured_grams: float,
    *,
    bracket_part_id: str = DEFAULT_PART_ID,
    filament_part_id: str = DEFAULT_FILAMENT_PART_ID,
) -> tuple[float | None, int]:
    """Update ``PM-0008`` quantity on ``PM-0003``'s BOM in temp ``parts.json``.

    Matches the sample convention (``8.81 g`` -> ``9 g``) by adding a ``0.19 g``
    purge allowance and rounding up to whole grams. Returns ``(old_qty, new_qty)``.
    """
    path = Path(parts_json_path)
    catalog = json.loads(path.read_text(encoding="utf-8"))
    bom_qty = max(1, int(math.ceil(measured_grams + PURGE_ALLOWANCE_G)))
    old_qty: float | None = None
    updated = False

    for part in catalog.get("parts", []):
        if part.get("id") != bracket_part_id:
            continue
        for row in part.get("bom", []):
            if row.get("part") == filament_part_id:
                old_qty = float(row.get("quantity", 0))
                row["quantity"] = bom_qty
                row["note"] = f"{measured_grams:.2f} g in the slice, and a little for the purge"
                updated = True
                break

    if not updated:
        raise ValueError(
            f"Could not find BOM entry {filament_part_id} under part {bracket_part_id} in {path}."
        )

    path.write_text(json.dumps(catalog, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return old_qty, bom_qty


def load_declared_fit_pairs(bomcad_toml_path: Path) -> dict[str, tuple[str, str]]:
    """Read ``[[fit]]`` ``id -> (a, b)`` mapping from ``bomcad.toml``."""
    path = Path(bomcad_toml_path)
    if not path.is_file():
        return {}
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    mapping: dict[str, tuple[str, str]] = {}
    for entry in data.get("fit", []):
        if isinstance(entry, dict):
            fid = str(entry.get("id") or "").strip()
            a = str(entry.get("a") or "").strip()
            b = str(entry.get("b") or "").strip()
            if fid and a and b:
                mapping[fid] = (a, b)
    return mapping


def _normalize_fit_status(raw: str | None) -> str:
    s = str(raw or "").strip().lower()
    if s in FIT_STATUSES:
        return s
    if s in ("ok", "passed"):
        return "pass"
    if s in ("overlap", "interfere", "interference"):
        return "cuts"
    return "warn"


def build_fit_evidence(
    checks_payload: dict[str, Any],
    declared_fits: dict[str, tuple[str, str]],
) -> dict[str, Any]:
    """Extract strict ``FitEvidence`` from ``bomcad --no-daemon --json checks``."""
    result = checks_payload.get("result") or {}
    checks = result.get("checks") or []

    pairs: list[dict[str, Any]] = []
    min_clearance: float | None = None
    max_interference = 0.0
    any_geom_failure = False
    pair_notes: list[str] = []
    meant_specs: list[str] = []

    for chk in checks:
        kind = str(chk.get("kind") or "")
        state = str(chk.get("state") or "").lower()
        ev = chk.get("evidence")

        if kind == "fit":
            cid = str(chk.get("id") or "")
            fit_id = cid.removeprefix("fit:")
            part_a, part_b = declared_fits.get(fit_id, (fit_id or "part-a", "assembly"))
            verdict = _normalize_fit_status(chk.get("verdict") or state)
            gap_mm: float | None = None
            if isinstance(ev, dict):
                if ev.get("least_mm") is not None:
                    gap_mm = round(float(ev["least_mm"]), 4)
                if ev.get("interference_mm3") is not None:
                    max_interference = max(max_interference, max(0.0, float(ev["interference_mm3"])))

            if gap_mm is not None:
                min_clearance = gap_mm if min_clearance is None else min(min_clearance, gap_mm)
                pair_notes.append(f"{fit_id} {gap_mm:.2f} mm ({verdict})")
            else:
                pair_notes.append(f"{fit_id} ({verdict})")

            meant = str(chk.get("meant") or "").strip()
            if meant:
                meant_specs.append(meant)

            if state != "pass" or verdict in ("fail", "cuts"):
                any_geom_failure = True

            pair_obj: dict[str, Any] = {"a": part_a, "b": part_b, "state": verdict}
            if gap_mm is not None:
                pair_obj["gap_mm"] = gap_mm
            pairs.append(pair_obj)

        elif kind == "rule":
            if state != "pass":
                any_geom_failure = True
            if isinstance(ev, dict):
                rkind = str(ev.get("kind") or "")
                if rkind in ("overlap", "move") and ev.get("value") is not None:
                    max_interference = max(max_interference, max(0.0, float(ev["value"])))
                elif rkind == "gap" and ev.get("value") is not None and min_clearance is None:
                    min_clearance = round(float(ev["value"]), 4)

        elif kind in ("solids", "catalog"):
            if state != "pass":
                any_geom_failure = True

    max_interference = round(max_interference, 4)
    if max_interference > 0.001:
        status = "cuts"
    elif any_geom_failure:
        status = "fail"
    elif pairs:
        status = "pass"
    else:
        status = "unmeasured"

    target_range = "; ".join(meant_specs)[:120] if meant_specs else "0.05 to 0.30 mm (fixed)"
    if status == "pass":
        summary = (
            f"All geometry rules and declared fits pass: {', '.join(pair_notes)}; "
            f"interference {max_interference:.3f} mm³."
        )
    elif status == "cuts":
        summary = (
            f"Interference detected ({max_interference:.3f} mm³): {', '.join(pair_notes)}."
        )
    elif status == "fail":
        summary = (
            f"One or more geometry rules or fits failed: {', '.join(pair_notes)}; "
            f"interference {max_interference:.3f} mm³."
        )
    else:
        summary = "No declared fit checks were returned by bomcad checks."

    evidence: dict[str, Any] = {
        "status": status,
        "summary": summary[:1000],
        "interference_mm3": max_interference,
        "target_range_mm": target_range,
        "pairs": pairs[:32],
    }
    if min_clearance is not None:
        evidence["min_clearance_mm"] = round(min_clearance, 4)
    return evidence


def build_slice_evidence(
    slice_run: presets.SliceRunResult,
    print_payload: dict[str, Any] | None,
) -> tuple[dict[str, Any], float | None]:
    """Build strict ``SliceEvidence`` and return ``(evidence, measured_grams)``."""
    if not slice_run.available or slice_run.status == "unmeasured":
        return (
            {
                "status": "unmeasured",
                "summary": (
                    slice_run.reason
                    or "BambuStudio CLI is not available on this host; slice evidence is unmeasured."
                )[:1000],
                "printer": presets.DEFAULT_MACHINE_PROFILE,
                "material": "PETG",
            },
            None,
        )

    if not slice_run.ok or print_payload is None:
        return (
            {
                "status": "fail",
                "summary": (slice_run.reason or "Offline BambuStudio slice failed.")[:1000],
                "printer": presets.DEFAULT_MACHINE_PROFILE,
                "material": "PETG",
                "slice_fresh": False,
            },
            None,
        )

    res = print_payload.get("result") or {}
    layers_raw = res.get("layers")
    layers = int(layers_raw) if layers_raw is not None and int(layers_raw) >= 0 else None
    seconds_raw = res.get("seconds")
    minutes = round(float(seconds_raw) / 60.0, 2) if seconds_raw is not None else None

    grams_raw = res.get("grams")
    filaments = res.get("filament") or []
    if grams_raw is None and filaments:
        grams_raw = sum(float(f.get("grams", 0.0)) for f in filaments if isinstance(f, dict))
    grams = round(float(grams_raw), 2) if grams_raw is not None else None

    printer = str(res.get("printer") or presets.DEFAULT_MACHINE_PROFILE)[:120]
    material = "PETG"
    if filaments and isinstance(filaments[0], dict) and filaments[0].get("material"):
        material = str(filaments[0]["material"])[:120]

    slicer_label = str(res.get("slicer") or (
        f"BambuStudio {slice_run.slicer_version}" if slice_run.slicer_version else "BambuStudio"
    ))
    slice_meta = res.get("slice") if isinstance(res.get("slice"), dict) else {}
    slice_state = str(slice_meta.get("state") or "").lower()
    stale = bool(res.get("stale", False))
    slice_fresh = (not stale) and (slice_state in ("current", "pass", ""))

    status = "current" if slice_fresh else "stale"
    parts_desc = [slicer_label]
    if layers is not None:
        parts_desc.append(f"{layers} layers")
    if minutes is not None:
        parts_desc.append(f"{minutes:.2f} min")
    if grams is not None:
        parts_desc.append(f"{grams:.2f} g {material}")
    parts_desc.append(f"on {presets.DEFAULT_BED_TYPE}")
    if slice_meta.get("said"):
        parts_desc.append(f"({slice_meta['said']})")

    evidence: dict[str, Any] = {
        "status": status,
        "summary": "; ".join(parts_desc)[:1000],
        "printer": printer,
        "material": material,
        "slice_fresh": slice_fresh,
    }
    if layers is not None:
        evidence["layers"] = layers
    if minutes is not None:
        evidence["print_time_minutes"] = minutes
    if grams is not None:
        evidence["filament_grams"] = grams
    return evidence, grams


def build_cost_evidence(
    baseline_bom: dict[str, Any],
    proposed_bom: dict[str, Any] | None,
    *,
    old_filament_qty: float | None,
    new_filament_qty: int | None,
    measured_grams: float | None,
    max_unit_cost_usd: float | None = None,
    max_delta_cost_usd: float | None = None,
) -> dict[str, Any]:
    """Compare baseline vs proposed ``bom PM-0001 plan=1 quantity=1`` into strict ``CostEvidence``."""
    base_res = baseline_bom.get("result") or {}
    currency = str(base_res.get("currency") or "USD")[:12]
    current_cost = (
        round(float(base_res["cost"]), 4) if base_res.get("cost") is not None else None
    )
    labor_minutes = base_res.get("minutes")
    hourly_rate = base_res.get("hourlyRate")

    if proposed_bom is None or measured_grams is None:
        return {
            "status": "unmeasured",
            "summary": (
                f"Baseline assembly unit materials cost is {current_cost:.2f} {currency}; "
                "proposed delta is unmeasured because offline slicing was unavailable."
                if current_cost is not None
                else "Unit cost delta is unmeasured because offline slicing was unavailable."
            )[:1000],
            "currency": currency,
            **({"current_unit_cost": current_cost} if current_cost is not None else {}),
            "tooling_cost": 0.0,
            "notes": "Re-run with BambuStudio installed to measure revised PETG filament grams and unit cost.",
        }

    prop_res = proposed_bom.get("result") or {}
    proposed_cost = (
        round(float(prop_res["cost"]), 4) if prop_res.get("cost") is not None else None
    )
    delta: float | None = None
    if current_cost is not None and proposed_cost is not None:
        delta = round(proposed_cost - current_cost, 4)

    over_budget = False
    if max_unit_cost_usd is not None and proposed_cost is not None and proposed_cost > max_unit_cost_usd:
        over_budget = True
    if max_delta_cost_usd is not None and delta is not None and delta > max_delta_cost_usd:
        over_budget = True

    status = "over_budget" if over_budget else "within_budget"

    delta_sign = "+" if (delta is not None and delta >= 0) else ""
    summary = (
        f"Assembly ({DEFAULT_ASSEMBLY_ID}) unit materials cost changes from "
        f"{current_cost:.3f} to {proposed_cost:.3f} {currency} ({delta_sign}{delta:.3f} {currency}) "
        f"for {new_filament_qty} g PETG ({measured_grams:.2f} g sliced + purge)."
        if current_cost is not None and proposed_cost is not None and delta is not None
        else "Measured revised BOM materials cost."
    )

    note_bits = []
    if old_filament_qty is not None and new_filament_qty is not None:
        note_bits.append(
            f"{DEFAULT_FILAMENT_PART_ID} PETG BOM qty updated {old_filament_qty:g} g -> {new_filament_qty} g"
        )
    if labor_minutes is not None and hourly_rate is not None:
        labor_cost = float(labor_minutes) * float(hourly_rate) / 60.0
        note_bits.append(
            f"Assembly labor unchanged at {float(labor_minutes):g} min (${labor_cost:.2f} @ ${float(hourly_rate):g}/hr)"
        )
    notes = "; ".join(note_bits)[:1000] if note_bits else None

    evidence: dict[str, Any] = {
        "status": status,
        "summary": summary[:1000],
        "currency": currency,
        "tooling_cost": 0.0,
    }
    if current_cost is not None:
        evidence["current_unit_cost"] = current_cost
    if proposed_cost is not None:
        evidence["proposed_unit_cost"] = proposed_cost
    if delta is not None:
        evidence["delta_unit_cost"] = delta
    if notes:
        evidence["notes"] = notes
    return evidence


def validate_proposal_payload(payload: dict[str, Any]) -> None:
    """Validate strictly against ``ProposalFileInput`` (``#[serde(deny_unknown_fields)]``)."""
    extra = set(payload.keys()) - PROPOSAL_KEYS
    if extra:
        raise ValueError(f"Proposal contains unknown top-level keys: {sorted(extra)}")
    if not payload.get("summary"):
        raise ValueError("Proposal 'summary' must be non-empty.")

    fit = payload.get("fit")
    if fit is not None:
        extra_fit = set(fit.keys()) - FIT_KEYS
        if extra_fit:
            raise ValueError(f"FitEvidence contains unknown keys: {sorted(extra_fit)}")
        if fit.get("status") not in FIT_STATUSES:
            raise ValueError(f"Invalid fit.status: {fit.get('status')!r}")
        for pair in fit.get("pairs", []):
            extra_pair = set(pair.keys()) - FIT_PAIR_KEYS
            if extra_pair:
                raise ValueError(f"FitPairEvidence contains unknown keys: {sorted(extra_pair)}")
            if pair.get("state") is not None and pair["state"] not in FIT_STATUSES:
                raise ValueError(f"Invalid fit pair state: {pair['state']!r}")

    sl = payload.get("slice")
    if sl is not None:
        extra_sl = set(sl.keys()) - SLICE_KEYS
        if extra_sl:
            raise ValueError(f"SliceEvidence contains unknown keys: {sorted(extra_sl)}")
        if sl.get("status") not in SLICE_STATUSES:
            raise ValueError(f"Invalid slice.status: {sl.get('status')!r}")

    cost = payload.get("cost")
    if cost is not None:
        extra_cost = set(cost.keys()) - COST_KEYS
        if extra_cost:
            raise ValueError(f"CostEvidence contains unknown keys: {sorted(extra_cost)}")
        if cost.get("status") not in COST_STATUSES:
            raise ValueError(f"Invalid cost.status: {cost.get('status')!r}")


def _proposal_bus_request(
    api_url: str,
    tenant: str,
    path_suffix: str,
    *,
    method: str = "GET",
    token: str | None = None,
    body: dict[str, Any] | None = None,
    timeout_seconds: int = 30,
) -> dict[str, Any]:
    """Call the unified Bomcad v2 ProposalBus HTTP API via stdlib ``urllib.request``."""
    base = api_url.rstrip("/")
    tenant_seg = urllib.parse.quote(tenant, safe="")
    url = f"{base}/api/v2/tenants/{tenant_seg}{path_suffix}"
    headers = {"Accept": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    raw_data: bytes | None = None
    if body is not None:
        raw_data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=raw_data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout_seconds) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as err:
        detail = err.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"ProposalBus {method} {url} failed ({err.code}): {detail}") from err


def evaluate_and_propose_request(
    project_dir: Path,
    request: dict[str, Any],
    *,
    bomcad_bin: Path,
    api_url: str = "http://127.0.0.1:3480",
    tenant: str = "default",
    api_token: str | None = None,
    agent_name: str = DEFAULT_AGENT_NAME,
    bambustudio_bin: Path | str | None = None,
    profiles_root: Path | str | None = None,
    no_slicer: bool = False,
    expected_part_id: str = DEFAULT_PART_ID,
    runner: Callable[..., subprocess.CompletedProcess[str]] | None = None,
    slicer_fn: Callable[..., presets.SliceRunResult] | None = None,
    http_fn: Callable[..., dict[str, Any]] | None = None,
) -> WorkOutcome:
    """Evaluate one pending PM-0003 request in an isolated temp workspace and submit proposal."""
    project_root = Path(project_dir).resolve()
    req_id = str(request.get("id") or "")
    part_id = str(request.get("part_id") or "")
    version = int(request.get("version") or 0)
    prompt = str(request.get("prompt") or "")
    constraints = str(request.get("constraints") or "")

    if part_id != expected_part_id:
        return WorkOutcome(
            request_id=req_id,
            part_id=part_id,
            version=version,
            status="declined",
            reason=f"Worker only handles part {expected_part_id}; ignoring {part_id}.",
        )

    source_script = project_root / "pump_mount.py"
    if not source_script.is_file():
        return WorkOutcome(
            request_id=req_id,
            part_id=part_id,
            version=version,
            status="declined",
            reason="Project does not contain pump_mount.py; cannot evaluate bracket revision.",
        )

    current_foot_t = read_current_foot_thickness(source_script)
    parsed = parse_foot_thickness_request(prompt, constraints, current_foot_t=current_foot_t)
    if not parsed.accepted or parsed.target_mm is None:
        return WorkOutcome(
            request_id=req_id,
            part_id=part_id,
            version=version,
            status="declined",
            reason=parsed.reason,
            target_mm=parsed.target_mm,
        )

    target_mm = parsed.target_mm
    before_digests = snapshot_source_digests(project_root)

    # Read baseline BOM cost from operator project read-only before opening temp copy.
    _, baseline_bom = run_json_cli(
        [
            str(bomcad_bin),
            "--no-daemon",
            "--json",
            "--root",
            str(project_root),
            "bom",
            DEFAULT_ASSEMBLY_ID,
            "plan=1",
            "quantity=1",
        ],
        runner=runner,
    )

    with tempfile.TemporaryDirectory(prefix="bomcad-pump-worker-") as tmp_str:
        tmp_root = Path(tmp_str).resolve()
        tmp_workspace = copy_project_isolated(project_root, tmp_root / "workspace")

        # 1. Update FOOT_T in temp copy and regenerate .mesh, .stl, docs/assembly.pdf.
        rewrite_foot_thickness(tmp_workspace / "pump_mount.py", target_mm)
        run_pump_mount_generator(tmp_workspace, runner=runner)

        # 2. Slice cad/bracket.stl offline inside <temp>/slicer (never touching repo root).
        if no_slicer:
            slice_run = presets.SliceRunResult(
                available=False,
                ok=False,
                status="unmeasured",
                reason="Offline slicing disabled via --no-slicer; slice evidence is unmeasured.",
            )
        else:
            slice_impl = slicer_fn or presets.slice_stl_with_bambustudio
            slice_run = slice_impl(
                tmp_workspace / "cad" / "bracket.stl",
                tmp_workspace / "prints" / "bracket.gcode.3mf",
                tmp_root / "slicer",
                bambustudio_bin=bambustudio_bin,
                profiles_root=profiles_root,
                runner=runner,
            )

        print_payload: dict[str, Any] | None = None
        if slice_run.available and slice_run.ok:
            _, print_payload = run_json_cli(
                [
                    str(bomcad_bin),
                    "--no-daemon",
                    "--json",
                    "--root",
                    str(tmp_workspace),
                    "print",
                    expected_part_id,
                ],
                runner=runner,
            )

        slice_ev, measured_grams = build_slice_evidence(slice_run, print_payload)

        # 3. Update PM-0008 filament grams in temp parts.json when sliced.
        old_filament_qty: float | None = None
        new_filament_qty: int | None = None
        proposed_bom: dict[str, Any] | None = None
        if measured_grams is not None:
            old_filament_qty, new_filament_qty = update_temp_parts_filament_grams(
                tmp_workspace / "parts.json",
                measured_grams,
                bracket_part_id=expected_part_id,
                filament_part_id=DEFAULT_FILAMENT_PART_ID,
            )
            _, proposed_bom = run_json_cli(
                [
                    str(bomcad_bin),
                    "--no-daemon",
                    "--json",
                    "--root",
                    str(tmp_workspace),
                    "bom",
                    DEFAULT_ASSEMBLY_ID,
                    "plan=1",
                    "quantity=1",
                ],
                runner=runner,
            )

        # 4. Run full geometry/fit/rule checks on regenerated temp workspace.
        _, checks_payload = run_json_cli(
            [
                str(bomcad_bin),
                "--no-daemon",
                "--json",
                "--root",
                str(tmp_workspace),
                "checks",
            ],
            allowed_returncodes=(0, 1),
            runner=runner,
        )
        declared_fits = load_declared_fit_pairs(tmp_workspace / "bomcad.toml")
        fit_ev = build_fit_evidence(checks_payload, declared_fits)

        # 5. Compute baseline vs proposed unit cost delta.
        cost_ev = build_cost_evidence(
            baseline_bom,
            proposed_bom,
            old_filament_qty=old_filament_qty,
            new_filament_qty=new_filament_qty,
            measured_grams=measured_grams,
            max_unit_cost_usd=parsed.max_unit_cost_usd,
            max_delta_cost_usd=parsed.max_delta_cost_usd,
        )

        delta_t = target_mm - current_foot_t
        direction = "Thicken" if delta_t > 0 else "Thin"
        summary = (
            f"{direction} {expected_part_id} bracket foot from "
            f"{current_foot_t:.1f} mm to {target_mm:.1f} mm (measured in isolated temp workspace)"
        )
        rationale_lines = [
            f"Updated FOOT_T from {format_mm_literal(current_foot_t)} to {format_mm_literal(target_mm)} mm "
            "in a temporary copy of the project and regenerated cad/pump-mount.mesh, cad/bracket.stl, "
            "and docs/assembly.pdf via `python3 -I pump_mount.py`.",
            f"Screw heads translate {delta_t:+.2f} mm vertically with the foot top face while keeping "
            "the upright face (X=50 mm) and cover seat (Z=48.5 mm) unchanged.",
            f"Fit check: {fit_ev['summary']}",
            f"Slice check: {slice_ev['summary']}",
            f"Cost check: {cost_ev['summary']}",
            "Source files in the operator project folder were not modified.",
        ]

        proposal_payload: dict[str, Any] = {
            "agent_name": agent_name[:120],
            "summary": summary[:2000],
            "rationale": " ".join(rationale_lines)[:4000],
            "affected_files": list(AFFECTED_FILES),
            "fit": fit_ev,
            "slice": slice_ev,
            "cost": cost_ev,
        }
        validate_proposal_payload(proposal_payload)

        # Write a plain regular non-symlink JSON file strictly inside tmp_root.
        proposal_json_path = tmp_root / "proposal.json"
        proposal_json_path.write_text(
            json.dumps(proposal_payload, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )

        # 6. Stage verified engineering proposal via unified ProposalBus `/api/v2/tenants/{tenant}/proposals`.
        bus_call = http_fn or _proposal_bus_request
        propose_reply = bus_call(
            api_url,
            tenant,
            "/proposals",
            method="POST",
            token=api_token,
            body={
                "area": "engineering",
                "kind": "eco_proposal",
                "title": summary[:200],
                "summary": " ".join(rationale_lines)[:1000],
                "source": "external_agent",
                "idempotent": True,
                "payload": {
                    "part_id": expected_part_id,
                    "request_id": req_id,
                    "expected_version": version,
                    "target_foot_t_mm": target_mm,
                    "proposal": proposal_payload,
                },
            },
        )

    after_digests = snapshot_source_digests(project_root)
    if before_digests != after_digests:
        raise RuntimeError(
            "Invariant violation: operator project files outside .bomcad/ changed during evaluation!"
        )

    if not propose_reply.get("ok"):
        raise RuntimeError(f"ProposalBus stage failed: {propose_reply.get('error')}")

    data = propose_reply.get("data") or {}
    staged = data.get("proposal") or {}
    verification = data.get("verification") or {}
    return WorkOutcome(
        request_id=req_id,
        part_id=part_id,
        version=int(staged.get("version") or (version + 1)),
        status="proposed",
        reason=summary,
        target_mm=target_mm,
        proposal_id=staged.get("id"),
        proposal_digest=verification.get("digest"),
    )


def poll_pending_requests(
    *,
    api_url: str,
    tenant: str,
    api_token: str | None = None,
    part_id: str = DEFAULT_PART_ID,
    http_fn: Callable[..., dict[str, Any]] | None = None,
) -> list[dict[str, Any]]:
    """Query pending engineering draft proposals via ``GET /api/v2/tenants/{tenant}/proposals``."""
    bus_call = http_fn or _proposal_bus_request
    reply = bus_call(
        api_url,
        tenant,
        "/proposals?area=engineering&status=draft",
        method="GET",
        token=api_token,
    )
    if not reply.get("ok"):
        raise RuntimeError(f"ProposalBus list failed: {reply.get('error')}")
    data = reply.get("data") or {}
    proposals = data.get("proposals") or []
    matching: list[dict[str, Any]] = []
    for prop in proposals:
        if not isinstance(prop, dict):
            continue
        payload = prop.get("payload") if isinstance(prop.get("payload"), dict) else {}
        prop_part = str(payload.get("part_id") or prop.get("part_id") or "")
        if prop_part == part_id:
            matching.append(
                {
                    "id": prop.get("id") or "",
                    "part_id": prop_part,
                    "version": int(prop.get("version") or 1),
                    "prompt": str(payload.get("prompt") or prop.get("title") or ""),
                    "constraints": str(payload.get("constraints") or prop.get("summary") or ""),
                }
            )
    return matching


def process_pending_once(
    project_dir: Path,
    *,
    bomcad_bin: Path,
    api_url: str = "http://127.0.0.1:3480",
    tenant: str = "default",
    api_token: str | None = None,
    part_id: str = DEFAULT_PART_ID,
    agent_name: str = DEFAULT_AGENT_NAME,
    bambustudio_bin: Path | str | None = None,
    profiles_root: Path | str | None = None,
    no_slicer: bool = False,
    runner: Callable[..., subprocess.CompletedProcess[str]] | None = None,
    slicer_fn: Callable[..., presets.SliceRunResult] | None = None,
    http_fn: Callable[..., dict[str, Any]] | None = None,
) -> list[WorkOutcome]:
    """Poll ProposalBus once and process every pending engineering request for ``part_id``."""
    pending = poll_pending_requests(
        api_url=api_url,
        tenant=tenant,
        api_token=api_token,
        part_id=part_id,
        http_fn=http_fn,
    )
    outcomes: list[WorkOutcome] = []
    for req in pending:
        try:
            outcome = evaluate_and_propose_request(
                project_dir,
                req,
                bomcad_bin=bomcad_bin,
                api_url=api_url,
                tenant=tenant,
                api_token=api_token,
                agent_name=agent_name,
                bambustudio_bin=bambustudio_bin,
                profiles_root=profiles_root,
                no_slicer=no_slicer,
                expected_part_id=part_id,
                runner=runner,
                slicer_fn=slicer_fn,
                http_fn=http_fn,
            )
        except Exception as exc:
            outcome = WorkOutcome(
                request_id=str(req.get("id") or ""),
                part_id=str(req.get("part_id") or part_id),
                version=int(req.get("version") or 0),
                status="error",
                reason=str(exc),
            )
        outcomes.append(outcome)
    return outcomes


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Bounded offline reference agent worker for Pump Mount bracket (PM-0003) "
            "staging verified proposals via ProposalBus /api/v2/tenants/{tenant}/proposals."
        )
    )
    parser.add_argument(
        "--project",
        required=True,
        help="Path to the Pump Mount project folder (source files are never modified).",
    )
    parser.add_argument(
        "--part",
        default=DEFAULT_PART_ID,
        help=f"Catalog part ID to poll (default: {DEFAULT_PART_ID}).",
    )
    parser.add_argument(
        "--api-url",
        default=os.environ.get("BOMCAD_API_URL", "http://127.0.0.1:3480"),
        help="Bomcad v2 HTTP server origin (default: $BOMCAD_API_URL or http://127.0.0.1:3480).",
    )
    parser.add_argument(
        "--tenant",
        default=os.environ.get("BOMCAD_TENANT", "default"),
        help="Target tenant slug on /api/v2/tenants/{tenant}/proposals.",
    )
    parser.add_argument(
        "--token",
        default=os.environ.get("BOMCAD_TOKEN"),
        help="Scoped Bearer token for ProposalBus authentication (default: $BOMCAD_TOKEN).",
    )
    parser.add_argument(
        "--once",
        action="store_true",
        help="Poll once, process all pending requests, and exit.",
    )
    parser.add_argument(
        "--poll-interval",
        type=float,
        default=2.0,
        help="Seconds between poll cycles when running continuously (default: 2.0).",
    )
    parser.add_argument(
        "--agent-name",
        default=DEFAULT_AGENT_NAME,
        help=f"Agent identifier recorded on submitted proposals (default: {DEFAULT_AGENT_NAME}).",
    )
    parser.add_argument(
        "--bomcad-bin",
        default=None,
        help="Explicit path to the `bomcad` CLI binary.",
    )
    parser.add_argument(
        "--bambustudio-bin",
        default=None,
        help="Explicit path to the BambuStudio CLI executable.",
    )
    parser.add_argument(
        "--profiles-dir",
        default=None,
        help="Explicit path to BambuStudio BBL stock profiles directory.",
    )
    parser.add_argument(
        "--no-slicer",
        action="store_true",
        help="Skip BambuStudio slicing and emit slice.status = 'unmeasured'.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit compact JSON summary to stdout.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    project_dir = Path(args.project).resolve()
    if not project_dir.is_dir():
        print(f"error: project directory not found: {project_dir}", file=sys.stderr)
        return 2

    try:
        bomcad_bin = find_binary("bomcad", args.bomcad_bin, "BOMCAD_BIN")
    except FileNotFoundError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    stop = False

    def _handle_signal(_signum: int, _frame: Any) -> None:
        nonlocal stop
        stop = True

    signal.signal(signal.SIGINT, _handle_signal)
    signal.signal(signal.SIGTERM, _handle_signal)

    seen_declined: set[tuple[str, int]] = set()
    had_error = False

    while True:
        outcomes = process_pending_once(
            project_dir,
            bomcad_bin=bomcad_bin,
            api_url=args.api_url,
            tenant=args.tenant,
            api_token=args.token,
            part_id=args.part,
            agent_name=args.agent_name,
            bambustudio_bin=args.bambustudio_bin,
            profiles_root=args.profiles_dir,
            no_slicer=args.no_slicer,
        )
        if args.once:
            payload = {
                "ok": not any(o.status == "error" for o in outcomes),
                "project": str(project_dir),
                "part": args.part,
                "applies_changes": False,
                "processed": [asdict(o) for o in outcomes],
            }
            if args.json:
                print(json.dumps(payload))
            else:
                print(json.dumps(payload, indent=2))
            return 0 if payload["ok"] else 1

        for outcome in outcomes:
            key = (outcome.request_id, outcome.version)
            if outcome.status == "declined" and key in seen_declined:
                continue
            if outcome.status == "declined":
                seen_declined.add(key)
            if outcome.status == "error":
                had_error = True
            print(json.dumps(asdict(outcome)), flush=True)

        if stop:
            break
        time.sleep(max(0.2, float(args.poll_interval)))

    return 1 if had_error else 0


if __name__ == "__main__":
    raise SystemExit(main())
