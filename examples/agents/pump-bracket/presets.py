"""BambuStudio stock preset resolver and offline CLI slicer helper.

Pure Python 3 standard library only (zero third-party packages).

BambuStudio's CLI does not follow a preset JSON's ``inherits`` chain when a
profile is passed by path (for example, loading a filament file directly drops
its inherited ``filament_density``). This module resolves each stock BBL preset
chain from oldest parent to leaf child (child keys win, ``inherits`` removed),
injects ``"curr_bed_type": "Textured PEI Plate"`` into the process preset, and
runs BambuStudio CLI offline inside an isolated temporary directory with:

  - absolute ``--datadir "<temp>/data"``
  - absolute ``--outputdir "<temp>/out"``
  - ``cwd="<temp>/out"`` so BambuStudio's ``result.json`` never pollutes the
    repository root or operator project folder.

When BambuStudio or its stock BBL profiles are absent on a host (for example on
non-macOS CI), :func:`slice_stl_with_bambustudio` returns an explicit
``unmeasured`` result rather than guessing or crashing.
"""

from __future__ import annotations

import json
import os
import plistlib
import shutil
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Mapping

DEFAULT_BAMBUSTUDIO_APP = Path("/Applications/BambuStudio.app")
DEFAULT_BAMBUSTUDIO_BIN = DEFAULT_BAMBUSTUDIO_APP / "Contents" / "MacOS" / "BambuStudio"
DEFAULT_PROFILES_ROOT = (
    DEFAULT_BAMBUSTUDIO_APP / "Contents" / "Resources" / "profiles" / "BBL"
)

DEFAULT_MACHINE_PROFILE = "Bambu Lab A1 mini 0.4 nozzle"
DEFAULT_PROCESS_PROFILE = "0.28mm Extra Draft @BBL A1M"
DEFAULT_FILAMENT_PROFILE = "Bambu PETG Basic @BBL A1M 0.4 nozzle"
DEFAULT_BED_TYPE = "Textured PEI Plate"
DEFAULT_EXPORT_NAME = "bracket.gcode.3mf"

DEFAULT_SLICER_TIMEOUT_SECONDS = 180

_VALID_CATEGORIES = ("machine", "process", "filament")


@dataclass(frozen=True)
class ResolvedPresetFiles:
    """Paths to merged, standalone preset JSON files inside a temp directory."""

    machine_json: Path
    process_json: Path
    filament_json: Path
    machine_chain: tuple[str, ...]
    process_chain: tuple[str, ...]
    filament_chain: tuple[str, ...]


@dataclass(frozen=True)
class SliceRunResult:
    """Outcome of attempting an offline BambuStudio CLI slice."""

    available: bool
    ok: bool
    status: str  # "sliced" | "unmeasured" | "fail"
    output_3mf: Path | None = None
    slicer_version: str | None = None
    reason: str = ""
    return_code: int | None = None
    result_json: dict[str, Any] | None = None
    preset_chains: dict[str, list[str]] | None = None


def _validate_profile_name(name: str) -> str:
    clean = str(name or "").strip()
    if (
        not clean
        or "/" in clean
        or "\\" in clean
        or "\x00" in clean
        or clean in (".", "..")
        or clean.startswith(".")
        or ".." in clean
    ):
        raise ValueError(f"Invalid BambuStudio profile name: {name!r}")
    return clean


def _find_profile_json(category_dir: Path, profile_name: str) -> Path:
    clean = _validate_profile_name(profile_name)
    canon_cat = category_dir.resolve()
    direct = category_dir / f"{clean}.json"
    if direct.exists():
        if direct.is_symlink() or not direct.is_file():
            raise ValueError(f"Refusing non-regular preset file: {direct}")
        canon = direct.resolve()
        if not canon.is_relative_to(canon_cat):
            raise ValueError(f"Preset path escapes profile directory: {direct}")
        return canon

    # Some BambuStudio releases nest vendor presets one directory deeper.
    matches = sorted(
        p
        for p in category_dir.rglob(f"{clean}.json")
        if not p.is_symlink() and p.is_file() and p.resolve().is_relative_to(canon_cat)
    )
    if matches:
        return matches[0].resolve()

    raise FileNotFoundError(
        f"BambuStudio {category_dir.name} preset '{clean}.json' not found under {category_dir}"
    )


def resolve_preset_chain(
    profiles_root: Path,
    category: str,
    profile_name: str,
    *,
    overrides: Mapping[str, Any] | None = None,
) -> tuple[dict[str, Any], tuple[str, ...]]:
    """Resolve and flatten a BambuStudio preset's ``inherits`` chain.

    Returns ``(merged_dict, chain_from_root_to_leaf)`` with ``inherits`` removed
    so BambuStudio CLI receives every ancestor setting (such as filament density
    and machine kinematics) in a single standalone JSON file.
    """
    if category not in _VALID_CATEGORIES:
        raise ValueError(f"Unsupported preset category {category!r}; expected one of {_VALID_CATEGORIES}")

    category_dir = Path(profiles_root) / category
    if not category_dir.is_dir():
        raise FileNotFoundError(f"BambuStudio preset directory missing: {category_dir}")

    layers: list[tuple[str, dict[str, Any]]] = []
    seen: set[str] = set()
    current: str | None = _validate_profile_name(profile_name)

    while current:
        if current in seen:
            raise ValueError(f"Cycle detected in BambuStudio {category} preset chain at {current!r}")
        seen.add(current)

        preset_path = _find_profile_json(category_dir, current)
        raw = json.loads(preset_path.read_text(encoding="utf-8"))
        if not isinstance(raw, dict):
            raise ValueError(f"Preset file {preset_path} did not contain a JSON object")

        layers.append((current, raw))
        parent = raw.get("inherits")
        if parent is None or parent == "":
            current = None
        elif isinstance(parent, str):
            current = _validate_profile_name(parent)
        else:
            raise ValueError(f"Preset {preset_path} has non-string 'inherits': {parent!r}")

    merged: dict[str, Any] = {}
    root_to_leaf = list(reversed(layers))
    for _name, layer in root_to_leaf:
        merged.update(layer)
    merged.pop("inherits", None)

    if overrides:
        merged.update(overrides)

    chain_names = tuple(name for name, _ in root_to_leaf)
    return merged, chain_names


def write_resolved_presets(
    profiles_root: Path,
    dest_dir: Path,
    *,
    machine_profile: str = DEFAULT_MACHINE_PROFILE,
    process_profile: str = DEFAULT_PROCESS_PROFILE,
    filament_profile: str = DEFAULT_FILAMENT_PROFILE,
    bed_type: str = DEFAULT_BED_TYPE,
) -> ResolvedPresetFiles:
    """Resolve the A1 mini + 0.28mm Extra Draft + PETG Basic presets into ``dest_dir``."""
    out = Path(dest_dir).resolve()
    out.mkdir(parents=True, exist_ok=True)

    machine_data, machine_chain = resolve_preset_chain(
        profiles_root, "machine", machine_profile
    )
    process_data, process_chain = resolve_preset_chain(
        profiles_root,
        "process",
        process_profile,
        overrides={"curr_bed_type": bed_type},
    )
    filament_data, filament_chain = resolve_preset_chain(
        profiles_root, "filament", filament_profile
    )

    machine_json = out / "machine.json"
    process_json = out / "process.json"
    filament_json = out / "filament.json"

    for path, payload in (
        (machine_json, machine_data),
        (process_json, process_data),
        (filament_json, filament_data),
    ):
        path.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    return ResolvedPresetFiles(
        machine_json=machine_json,
        process_json=process_json,
        filament_json=filament_json,
        machine_chain=machine_chain,
        process_chain=process_chain,
        filament_chain=filament_chain,
    )


def detect_bambustudio_version(bambustudio_bin: Path | None = None) -> str | None:
    """Read the installed BambuStudio bundle version from Info.plist without launching the app."""
    binary = Path(bambustudio_bin) if bambustudio_bin else DEFAULT_BAMBUSTUDIO_BIN
    # Expected layout: .../BambuStudio.app/Contents/MacOS/BambuStudio
    info_plist = binary.parent.parent / "Info.plist"
    if not info_plist.is_file():
        return None
    try:
        with info_plist.open("rb") as fh:
            info = plistlib.load(fh)
        for key in ("CFBundleShortVersionString", "CFBundleVersion"):
            val = info.get(key)
            if isinstance(val, str) and val.strip():
                return val.strip()
    except Exception:
        return None
    return None


def resolve_bambustudio_paths(
    bambustudio_bin: Path | str | None = None,
    profiles_root: Path | str | None = None,
) -> tuple[Path, Path]:
    """Resolve BambuStudio executable and stock BBL profiles folder."""
    raw_bin = bambustudio_bin or os.environ.get("BOMCAD_BAMBUSTUDIO") or DEFAULT_BAMBUSTUDIO_BIN
    raw_profiles = (
        profiles_root
        or os.environ.get("BOMCAD_BAMBUSTUDIO_PROFILES")
        or DEFAULT_PROFILES_ROOT
    )
    return Path(raw_bin), Path(raw_profiles)


def slice_stl_with_bambustudio(
    stl_path: Path,
    dest_3mf_path: Path,
    work_dir: Path,
    *,
    bambustudio_bin: Path | str | None = None,
    profiles_root: Path | str | None = None,
    machine_profile: str = DEFAULT_MACHINE_PROFILE,
    process_profile: str = DEFAULT_PROCESS_PROFILE,
    filament_profile: str = DEFAULT_FILAMENT_PROFILE,
    bed_type: str = DEFAULT_BED_TYPE,
    export_name: str = DEFAULT_EXPORT_NAME,
    timeout_seconds: int = DEFAULT_SLICER_TIMEOUT_SECONDS,
    runner: Callable[..., subprocess.CompletedProcess[str]] | None = None,
) -> SliceRunResult:
    """Slice ``stl_path`` offline into ``dest_3mf_path`` using isolated temp folders.

    Always passes absolute ``--datadir`` and ``--outputdir`` inside ``work_dir``
    and executes with ``cwd="<work_dir>/out"`` so BambuStudio's ``result.json``
    stays strictly inside the temporary directory.
    """
    binary, profiles = resolve_bambustudio_paths(bambustudio_bin, profiles_root)
    version = detect_bambustudio_version(binary)

    if not binary.is_file() or not os.access(binary, os.X_OK):
        return SliceRunResult(
            available=False,
            ok=False,
            status="unmeasured",
            slicer_version=version,
            reason=f"BambuStudio executable not installed at {binary}; skipping offline slice.",
        )

    if not profiles.is_dir():
        return SliceRunResult(
            available=False,
            ok=False,
            status="unmeasured",
            slicer_version=version,
            reason=f"BambuStudio BBL profiles directory not found at {profiles}; skipping offline slice.",
        )

    stl_resolved = Path(stl_path).resolve()
    if not stl_resolved.is_file():
        return SliceRunResult(
            available=True,
            ok=False,
            status="fail",
            slicer_version=version,
            reason=f"Input STL file not found: {stl_resolved}",
        )

    work_root = Path(work_dir).resolve()
    presets_dir = work_root / "presets"
    data_dir = work_root / "data"
    out_dir = work_root / "out"
    data_dir.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)

    try:
        resolved = write_resolved_presets(
            profiles,
            presets_dir,
            machine_profile=machine_profile,
            process_profile=process_profile,
            filament_profile=filament_profile,
            bed_type=bed_type,
        )
    except Exception as exc:
        return SliceRunResult(
            available=True,
            ok=False,
            status="fail",
            slicer_version=version,
            reason=f"Failed to resolve BambuStudio presets: {exc}",
        )

    preset_chains = {
        "machine": list(resolved.machine_chain),
        "process": list(resolved.process_chain),
        "filament": list(resolved.filament_chain),
    }

    cmd = [
        str(binary),
        "--datadir",
        str(data_dir),
        "--load-settings",
        f"{resolved.machine_json};{resolved.process_json}",
        "--load-filaments",
        str(resolved.filament_json),
        "--arrange",
        "1",
        "--orient",
        "0",
        "--ensure-on-bed",
        "--slice",
        "0",
        "--outputdir",
        str(out_dir),
        "--export-3mf",
        export_name,
        str(stl_resolved),
    ]

    exec_fn = runner or subprocess.run
    try:
        proc = exec_fn(
            cmd,
            cwd=str(out_dir),
            capture_output=True,
            text=True,
            timeout=timeout_seconds,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return SliceRunResult(
            available=True,
            ok=False,
            status="fail",
            slicer_version=version,
            reason=f"BambuStudio CLI timed out after {timeout_seconds}s.",
            preset_chains=preset_chains,
        )
    except OSError as exc:
        return SliceRunResult(
            available=False,
            ok=False,
            status="unmeasured",
            slicer_version=version,
            reason=f"Could not execute BambuStudio CLI: {exc}",
            preset_chains=preset_chains,
        )

    result_meta: dict[str, Any] | None = None
    result_json_path = out_dir / "result.json"
    if result_json_path.is_file():
        try:
            parsed = json.loads(result_json_path.read_text(encoding="utf-8"))
            if isinstance(parsed, dict):
                result_meta = parsed
        except Exception:
            result_meta = None

    exported_3mf = out_dir / export_name
    if proc.returncode != 0 or not exported_3mf.is_file() or exported_3mf.stat().st_size == 0:
        err_hint = ""
        if result_meta and result_meta.get("error_string"):
            err_hint = f" ({result_meta['error_string']})"
        elif proc.stderr:
            first_line = proc.stderr.strip().splitlines()[-1]
            err_hint = f" ({first_line[:180]})"
        return SliceRunResult(
            available=True,
            ok=False,
            status="fail",
            slicer_version=version,
            reason=f"BambuStudio CLI exited with code {proc.returncode}{err_hint}.",
            return_code=proc.returncode,
            result_json=result_meta,
            preset_chains=preset_chains,
        )

    dest_3mf = Path(dest_3mf_path)
    dest_3mf.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(exported_3mf, dest_3mf)

    return SliceRunResult(
        available=True,
        ok=True,
        status="sliced",
        output_3mf=dest_3mf,
        slicer_version=version,
        reason="Offline slice completed cleanly.",
        return_code=proc.returncode,
        result_json=result_meta,
        preset_chains=preset_chains,
    )
