#!/usr/bin/env python3
"""
CPU-only Modal Rust CI Runner for Bomcad (bomcad-cargo-ci).

Offloads `cargo check` / `cargo test` / `cargo clippy` from Derek's 8 GB M3 Mac
onto isolated 8-vCPU / 16 GB RAM Linux containers with zero GPU quota usage,
zero local disk bloat, and safe concurrent execution across parallel workers.

Cache & Concurrency Architecture:
- Modal Volume `bomcad-cargo-cache` (v2) mounted at `/cache`:
  - `/cache/cargo`: shared Cargo registry/crate cache (offline-first after warm).
  - `/cache/sccache`: shared content-addressed sccache disk cache (20 GB ceiling).
- Per-container ephemeral `/tmp/target` + `/tmp/work` with mtime-preserving sync:
  - Concurrent containers never contend on Cargo's `.cargo-lock`.
  - Parallel containers share compiled artifacts via `RUSTC_WRAPPER=sccache`
    with `CARGO_INCREMENTAL=0`.
  - Sequential invocations hitting a warm container (`scaledown_window=60`) also
    reuse `/tmp/target` incrementally.

Usage:
  modal deploy scripts/ci/modal_cargo.py
  modal run scripts/ci/modal_cargo.py --cmd "check -p bomcad-platform-db -p bomcad-auth -p bomcad-master"
  modal run scripts/ci/modal_cargo.py --cmd "test -p bomcad-erp-core"
  modal run scripts/ci/modal_cargo.py --cmd "test -p bomcad-platform-db --features postgres" --with-postgres
"""
from __future__ import annotations

import argparse
import contextlib
import io
import os
import pwd
import re
import secrets
import shlex
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
import zlib
from pathlib import Path
from typing import Any, Iterator

import modal

APP_NAME = "bomcad-cargo-ci"
VOLUME_NAME = "bomcad-cargo-cache"
SCCACHE_VERSION = "v0.21.0"
SCCACHE_TARBALL = f"sccache-{SCCACHE_VERSION}-x86_64-unknown-linux-musl"
SCCACHE_URL = (
    f"https://github.com/mozilla/sccache/releases/download/"
    f"{SCCACHE_VERSION}/{SCCACHE_TARBALL}.tar.gz"
)

CACHE_ROOT = Path("/cache")
CARGO_CACHE_DIR = CACHE_ROOT / "cargo"
CARGO_INDEX_ARCHIVE = CARGO_CACHE_DIR / "index.tar.gz"
SCCACHE_DIR = CACHE_ROOT / "sccache"
LOCAL_CARGO_HOME = Path("/tmp/cargo-home")
WORK_DIR = Path("/tmp/work")
TARGET_DIR = Path("/tmp/target")

BUNDLE_ROOTS = (
    "Cargo.toml",
    "Cargo.lock",
    "crates",
    "contracts",
    "examples",
    "step",
    "web/mcp-app/dist/viewer.html",
)
# Folders left out wherever they appear inside a bundle root.
EXCLUDED_DIRS = frozenset({"target", ".git", ".local", "node_modules", "__pycache__"})
EXCLUDED_SUFFIXES = (".png", ".mp4")
MAX_BUNDLE_WARN_BYTES = 15 * 1024 * 1024
MAX_BUNDLE_HARD_BYTES = 50 * 1024 * 1024

LOCKBOX_BIN = Path.home() / ".local/bin/lockbox"

app = modal.App(APP_NAME)

cargo_cache_vol = modal.Volume.from_name(
    VOLUME_NAME,
    create_if_missing=True,
    version=2,
)

cargo_image = (
    modal.Image.from_registry("rust:slim-bookworm", add_python="3.12")
    .apt_install(
        "build-essential",
        "cmake",
        "ninja-build",
        "pkg-config",
        "libssl-dev",
        "libxml2-utils",
        "openssl",
        "postgresql",
        "postgresql-contrib",
        "ca-certificates",
        "curl",
        "git",
        "libvulkan1",
        "mesa-vulkan-drivers",
    )
    .run_commands(
        f"curl -fsSL {SCCACHE_URL} | tar -xz -C /tmp "
        f"&& install -m 0755 /tmp/{SCCACHE_TARBALL}/sccache /usr/local/bin/sccache "
        f"&& rm -rf /tmp/{SCCACHE_TARBALL}",
        "rustc --version && cargo --version && sccache --version && openssl version && xmllint --version",
    )
)

_CONTAINER_INVOCATIONS = 0
_LOADED_INDEX_STAMP: tuple[int, int] | None = None


def _find_repo_root() -> Path:
    here = Path(__file__).resolve()
    for parent in (here.parent, *here.parents):
        if (parent / "Cargo.toml").is_file() and (parent / "crates").is_dir():
            return parent
    return Path.cwd().resolve()


def _should_exclude_rel(rel_posix: str) -> bool:
    parts = Path(rel_posix).parts
    if not parts:
        return True
    if rel_posix.startswith(("examples/pump-mount/", "examples/ranch-monitor/")) or rel_posix == "web/mcp-app/dist/viewer.html":
        return False
    if any(part in EXCLUDED_DIRS for part in parts):
        return True
    low = rel_posix.lower()
    if low.endswith(EXCLUDED_SUFFIXES):
        return True
    return False


def _collect_bundle_files(repo: Path) -> list[str]:
    existing_roots = [r for r in BUNDLE_ROOTS if (repo / r).exists()]
    if not existing_roots:
        raise FileNotFoundError(f"No Rust workspace roots found under {repo}")

    files: list[str] = []
    git_ok = False
    if (repo / ".git").exists():
        proc = subprocess.run(
            [
                "git",
                "-C",
                str(repo),
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                *existing_roots,
            ],
            capture_output=True,
            check=False,
        )
        if proc.returncode == 0:
            git_ok = True
            seen: set[str] = set()
            for raw in proc.stdout.split(b"\0"):
                if not raw:
                    continue
                rel = raw.decode("utf-8", errors="surrogateescape")
                if rel in seen or _should_exclude_rel(rel):
                    continue
                if (repo / rel).is_file():
                    seen.add(rel)
                    files.append(rel)

    if not git_ok:
        for root_name in existing_roots:
            root_path = repo / root_name
            if root_path.is_file():
                if not _should_exclude_rel(root_name):
                    files.append(root_name)
            elif root_path.is_dir():
                for p in sorted(root_path.rglob("*")):
                    if not p.is_file():
                        continue
                    rel = p.relative_to(repo).as_posix()
                    if not _should_exclude_rel(rel):
                        files.append(rel)

    files.sort()
    return files


def _pack_source_bundle(repo: Path) -> tuple[bytes, int]:
    rel_files = _collect_bundle_files(repo)
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz", compresslevel=6) as tf:
        for rel in rel_files:
            full = repo / rel
            if not full.is_file():
                continue
            tf.add(full, arcname=rel, recursive=False)
    data = buf.getvalue()
    if len(data) > MAX_BUNDLE_HARD_BYTES:
        raise RuntimeError(
            f"Source bundle is {len(data) / (1024 * 1024):.2f} MB "
            f"(hard cap {MAX_BUNDLE_HARD_BYTES / (1024 * 1024):.0f} MB); check untracked binaries."
        )
    return data, len(rel_files)


def _safe_extract_tar_gz(bundle_tgz: bytes, dest: Path) -> None:
    dest_resolved = dest.resolve()
    with tarfile.open(fileobj=io.BytesIO(bundle_tgz), mode="r:gz") as tf:
        for member in tf.getmembers():
            member_path = (dest_resolved / member.name).resolve()
            if not str(member_path).startswith(str(dest_resolved) + os.sep) and member_path != dest_resolved:
                raise ValueError(f"Unsafe tar member path: {member.name}")
            if member.issym() or member.islnk():
                raise ValueError(f"Unsupported link member in bundle: {member.name}")
        tf.extractall(dest_resolved)


def _sync_workspace(bundle_tgz: bytes, work_dir: Path) -> None:
    """Sync unpacked bundle into work_dir while preserving mtimes on unchanged files."""
    stage = Path(tempfile.mkdtemp(prefix="bomcad-stage-", dir="/tmp"))
    try:
        _safe_extract_tar_gz(bundle_tgz, stage)
        if not work_dir.exists():
            shutil.move(str(stage), str(work_dir))
            return

        seen_files: set[Path] = set()
        for src in stage.rglob("*"):
            if not src.is_file():
                continue
            rel = src.relative_to(stage)
            seen_files.add(rel)
            dst = work_dir / rel
            src_bytes = src.read_bytes()
            src_mode = src.stat().st_mode & 0o777
            if dst.is_file():
                try:
                    if dst.read_bytes() == src_bytes:
                        if (dst.stat().st_mode & 0o777) != src_mode:
                            os.chmod(dst, src_mode)
                        continue
                except OSError:
                    pass
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_bytes(src_bytes)
            os.chmod(dst, src_mode)

        # Remove files deleted since the previous run on this warm container.
        for existing in list(work_dir.rglob("*")):
            if existing.is_file():
                rel = existing.relative_to(work_dir)
                if rel not in seen_files:
                    existing.unlink(missing_ok=True)

        # Prune empty directories bottom-up.
        for dirpath, dirnames, filenames in os.walk(work_dir, topdown=False):
            p = Path(dirpath)
            if p == work_dir:
                continue
            if not dirnames and not filenames:
                try:
                    p.rmdir()
                except OSError:
                    pass
    finally:
        if stage.exists():
            shutil.rmtree(stage, ignore_errors=True)


def _find_pg_bin() -> Path:
    candidates = sorted(Path("/usr/lib/postgresql").glob("*/bin"))
    if not candidates:
        raise RuntimeError("PostgreSQL binaries not found under /usr/lib/postgresql/*/bin")
    return candidates[-1]


def _pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


@contextlib.contextmanager
def _temp_postgres() -> Iterator[str]:
    """Start an ephemeral local PostgreSQL server tuned for fast CI tests."""
    pg_bin = _find_pg_bin()
    pg_user = pwd.getpwnam("postgres")
    port = _pick_free_port()

    base_dir = Path(tempfile.mkdtemp(prefix=f"bomcad-pg-{secrets.token_hex(4)}-", dir="/tmp"))
    data_dir = base_dir / "data"
    run_dir = base_dir / "run"
    log_file = base_dir / "postgres.log"
    os.chmod(base_dir, 0o755)
    os.chown(base_dir, pg_user.pw_uid, pg_user.pw_gid)
    data_dir.mkdir(mode=0o700)
    run_dir.mkdir(mode=0o700)
    os.chown(data_dir, pg_user.pw_uid, pg_user.pw_gid)
    os.chown(run_dir, pg_user.pw_uid, pg_user.pw_gid)

    pg_env = {
        "PATH": f"{pg_bin}:/usr/local/bin:/usr/bin:/bin",
        "HOME": pg_user.pw_dir,
        "USER": "postgres",
        "LC_ALL": "C",
    }

    def run_pg(args: list[str], check: bool = True) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            args,
            env=pg_env,
            user=pg_user.pw_uid,
            group=pg_user.pw_gid,
            capture_output=True,
            text=True,
            check=check,
        )

    started = False
    try:
        init_res = run_pg(
            [
                str(pg_bin / "initdb"),
                "-D",
                str(data_dir),
                "-U",
                "postgres",
                "--auth=trust",
                "--encoding=UTF8",
                "--locale=C",
            ],
            check=False,
        )
        if init_res.returncode != 0:
            raise RuntimeError(f"initdb failed: {init_res.stderr or init_res.stdout}")

        with (data_dir / "postgresql.conf").open("a", encoding="utf-8") as fh:
            fh.write(
                f"\nlisten_addresses = '127.0.0.1'\n"
                f"port = {port}\n"
                f"unix_socket_directories = '{run_dir}'\n"
                f"fsync = off\n"
                f"synchronous_commit = off\n"
                f"full_page_writes = off\n"
                f"max_connections = 200\n"
                f"shared_buffers = 256MB\n"
            )

        start_res = run_pg(
            [
                str(pg_bin / "pg_ctl"),
                "-D",
                str(data_dir),
                "-l",
                str(log_file),
                "-w",
                "-t",
                "30",
                "start",
            ],
            check=False,
        )
        if start_res.returncode != 0:
            pg_log = log_file.read_text(encoding="utf-8", errors="replace") if log_file.is_file() else ""
            raise RuntimeError(
                f"pg_ctl start failed: {start_res.stderr or start_res.stdout}\n{pg_log}"
            )
        started = True

        db_name = "bomcad_test"
        create_res = run_pg(
            [
                str(pg_bin / "createdb"),
                "-h",
                "127.0.0.1",
                "-p",
                str(port),
                "-U",
                "postgres",
                db_name,
            ],
            check=False,
        )
        if create_res.returncode != 0:
            raise RuntimeError(f"createdb failed: {create_res.stderr or create_res.stdout}")

        yield f"postgres://postgres:postgres@127.0.0.1:{port}/{db_name}"
    finally:
        if started:
            run_pg(
                [str(pg_bin / "pg_ctl"), "-D", str(data_dir), "-m", "immediate", "stop"],
                check=False,
            )
        shutil.rmtree(base_dir, ignore_errors=True)


def _parse_sccache_stats(text: str) -> dict[str, int]:
    out: dict[str, int] = {}
    patterns = {
        "compile_requests": r"Compile requests\s+(\d+)",
        "cache_hits": r"Cache hits\s+(\d+)",
        "cache_misses": r"Cache misses\s+(\d+)",
        "non_cacheable": r"Non-cacheable calls\s+(\d+)",
        "cache_errors": r"Cache errors\s+(\d+)",
    }
    for key, pat in patterns.items():
        m = re.search(pat, text)
        if m:
            out[key] = int(m.group(1))
    return out


def _pack_cargo_index_archive(local_index_dir: Path) -> bool:
    if not local_index_dir.is_dir() or not any(local_index_dir.iterdir()):
        return False
    CARGO_CACHE_DIR.mkdir(parents=True, exist_ok=True)
    tmp_path = CARGO_CACHE_DIR / f".index-{secrets.token_hex(4)}.tar.gz"
    try:
        with tarfile.open(tmp_path, mode="w:gz", compresslevel=1) as tf:
            tf.add(local_index_dir, arcname=".")
        os.replace(tmp_path, CARGO_INDEX_ARCHIVE)
        return True
    except Exception:
        tmp_path.unlink(missing_ok=True)
        return False


def _setup_local_cargo_home() -> tuple[Path, bool]:
    """Mount local NVMe CARGO_HOME with `.crate` cache symlinked to `/cache/cargo`.

    Keeps `.package-cache`, sparse `registry/index`, and unpacked `registry/src`
    on fast local container NVMe to eliminate Modal Volume FUSE small-file latency,
    while sharing `.crate` tarballs and a single-file `index.tar.gz` across containers.
    """
    global _LOADED_INDEX_STAMP
    (CARGO_CACHE_DIR / "registry" / "cache").mkdir(parents=True, exist_ok=True)
    (CARGO_CACHE_DIR / "git").mkdir(parents=True, exist_ok=True)

    local_index = LOCAL_CARGO_HOME / "registry" / "index"
    (LOCAL_CARGO_HOME / "registry" / "src").mkdir(parents=True, exist_ok=True)
    if local_index.is_symlink():
        local_index.unlink()
    local_index.mkdir(parents=True, exist_ok=True)

    for rel in (Path("registry/cache"), Path("git")):
        link_path = LOCAL_CARGO_HOME / rel
        target_path = CARGO_CACHE_DIR / rel
        if link_path.is_symlink():
            if link_path.resolve() == target_path.resolve():
                continue
            link_path.unlink()
        elif link_path.exists():
            shutil.rmtree(link_path)
        link_path.symlink_to(target_path)

    migrated_index = False
    if CARGO_INDEX_ARCHIVE.is_file():
        st = CARGO_INDEX_ARCHIVE.stat()
        stamp = (st.st_mtime_ns, st.st_size)
        if _LOADED_INDEX_STAMP != stamp or not any(local_index.iterdir()):
            with tarfile.open(CARGO_INDEX_ARCHIVE, mode="r:gz") as tf:
                tf.extractall(local_index)
            _LOADED_INDEX_STAMP = stamp
    elif (CARGO_CACHE_DIR / "registry" / "index").is_dir() and not any(local_index.iterdir()):
        # One-time migration from legacy unpacked `/cache/cargo/registry/index`.
        shutil.copytree(CARGO_CACHE_DIR / "registry" / "index", local_index, dirs_exist_ok=True)
        if _pack_cargo_index_archive(local_index):
            st = CARGO_INDEX_ARCHIVE.stat()
            _LOADED_INDEX_STAMP = (st.st_mtime_ns, st.st_size)
            migrated_index = True

    return LOCAL_CARGO_HOME, migrated_index


def _is_offline_cache_miss(stderr: str) -> bool:
    low = stderr.lower()
    return (
        "--offline" in low
        or "offline mode" in low
        or "in the offline mode" in low
        or "cannot be downloaded" in low
        or ("failed to get `" in low and "offline" in low)
    )


@app.function(
    image=cargo_image,
    cpu=8.0,
    memory=16384,
    scaledown_window=60,
    timeout=900,
    max_containers=12,
    volumes={str(CACHE_ROOT): cargo_cache_vol},
)
def run_cargo(
    bundle_tgz: bytes,
    cargo_args: list[str],
    with_postgres: bool = False,
    clean: bool = False,
    extra_env: dict[str, str] | None = None,
) -> dict[str, Any]:
    global _CONTAINER_INVOCATIONS
    _CONTAINER_INVOCATIONS += 1
    warm_container = _CONTAINER_INVOCATIONS > 1
    t_start = time.monotonic()

    # Stop any leftover sccache daemon before volume reload so no /cache handles are open.
    subprocess.run(["sccache", "--stop-server"], capture_output=True, check=False)
    try:
        cargo_cache_vol.reload()
    except Exception:
        pass

    CARGO_CACHE_DIR.mkdir(parents=True, exist_ok=True)
    SCCACHE_DIR.mkdir(parents=True, exist_ok=True)
    cargo_home, migrated_index = _setup_local_cargo_home()
    if clean and TARGET_DIR.exists():
        shutil.rmtree(TARGET_DIR, ignore_errors=True)
    TARGET_DIR.mkdir(parents=True, exist_ok=True)

    t0 = time.monotonic()
    _sync_workspace(bundle_tgz, WORK_DIR)
    t_sync = time.monotonic() - t0

    env = os.environ.copy()
    env.update(
        {
            "CARGO_HOME": str(cargo_home),
            "CARGO_TARGET_DIR": str(TARGET_DIR),
            "RUSTC_WRAPPER": "/usr/local/bin/sccache",
            "SCCACHE_DIR": str(SCCACHE_DIR),
            "SCCACHE_CACHE_SIZE": "20G",
            "SCCACHE_IDLE_TIMEOUT": "0",
            "CARGO_INCREMENTAL": "0",
            "CARGO_BUILD_JOBS": "8",
            "CARGO_TERM_COLOR": "never",
            "RUST_BACKTRACE": "1",
        }
    )
    if extra_env:
        env.update(extra_env)

    # Start sccache fresh against the reloaded /cache/sccache and reset per-run counters.
    subprocess.run(["sccache", "--start-server"], env=env, capture_output=True, check=False)
    subprocess.run(["sccache", "--zero-stats"], env=env, capture_output=True, check=False)

    # Offline-first execution: avoids crates.io network + full-workspace fetch overhead.
    # Falls back to online cargo only if a requested crate/index entry is missing locally.
    registry_cache = CARGO_CACHE_DIR / "registry" / "cache"
    has_cached_registry = registry_cache.is_dir() and any(registry_cache.iterdir())
    can_use_offline = (
        has_cached_registry
        and bool(cargo_args)
        and not cargo_args[0].startswith("-")
        and "--offline" not in cargo_args
    )

    offline = can_use_offline
    cargo_home_dirty = (not has_cached_registry) or migrated_index
    online_ran = not offline
    pg_active = False

    t0 = time.monotonic()
    with contextlib.ExitStack() as stack:
        if with_postgres:
            pg_url = stack.enter_context(_temp_postgres())
            env["TEST_DATABASE_URL"] = pg_url
            pg_active = True

        cmd_try = ["cargo"] + (["--offline"] if offline else []) + cargo_args
        proc = subprocess.run(
            cmd_try,
            cwd=str(WORK_DIR),
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )

        if offline and proc.returncode != 0 and _is_offline_cache_miss(proc.stderr):
            offline = False
            cargo_home_dirty = True
            online_ran = True
            proc = subprocess.run(
                ["cargo", *cargo_args],
                cwd=str(WORK_DIR),
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
    t_cargo = time.monotonic() - t0

    if online_ran or not CARGO_INDEX_ARCHIVE.is_file():
        global _LOADED_INDEX_STAMP
        if _pack_cargo_index_archive(cargo_home / "registry" / "index"):
            st = CARGO_INDEX_ARCHIVE.stat()
            _LOADED_INDEX_STAMP = (st.st_mtime_ns, st.st_size)
            cargo_home_dirty = True

    stats_proc = subprocess.run(
        ["sccache", "--show-stats"],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    sccache_stats = _parse_sccache_stats(stats_proc.stdout)

    # Flush and close all handles on /cache before committing the volume.
    subprocess.run(["sccache", "--stop-server"], env=env, capture_output=True, check=False)

    t0 = time.monotonic()
    commit_note = "skipped"
    should_commit = cargo_home_dirty or sccache_stats.get("cache_misses", 0) > 0
    if should_commit:
        try:
            cargo_cache_vol.commit()
            commit_note = "committed"
        except Exception as exc:
            commit_note = f"warn:{type(exc).__name__}"
    t_commit = time.monotonic() - t0

    return {
        "returncode": proc.returncode,
        "stdout_z": zlib.compress(proc.stdout.encode("utf-8", errors="replace"), level=3),
        "stderr_z": zlib.compress(proc.stderr.encode("utf-8", errors="replace"), level=3),
        "elapsed_total": round(time.monotonic() - t_start, 2),
        "elapsed_sync": round(t_sync, 2),
        "elapsed_cargo": round(t_cargo, 2),
        "elapsed_commit": round(t_commit, 2),
        "offline": offline,
        "warm_container": warm_container,
        "pg_active": pg_active,
        "sccache_stats": sccache_stats,
        "commit_note": commit_note,
    }


def _ensure_lockbox_env() -> None:
    if os.environ.get("MODAL_TOKEN_ID") and os.environ.get("MODAL_TOKEN_SECRET"):
        return
    if not LOCKBOX_BIN.is_file():
        return
    for env_key, box_name in (
        ("MODAL_TOKEN_ID", "modal-token-id"),
        ("MODAL_TOKEN_SECRET", "modal"),
    ):
        if os.environ.get(env_key):
            continue
        res = subprocess.run(
            [str(LOCKBOX_BIN), "get", box_name],
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode == 0 and res.stdout.strip():
            os.environ[env_key] = res.stdout.strip()


def _parse_cargo_cmd(cmd: str) -> list[str]:
    tokens = shlex.split(cmd.strip())
    if tokens and tokens[0] == "cargo":
        tokens = tokens[1:]
    if not tokens:
        raise ValueError("--cmd must specify a cargo subcommand, e.g. 'test -p bomcad-erp-core'")
    return tokens


def _execute_local(
    cmd: str,
    with_postgres: bool = False,
    clean: bool = False,
    ephemeral: bool = False,
    root: str = "",
) -> int:
    t_wall = time.monotonic()
    repo = Path(root).resolve() if root else _find_repo_root()
    cargo_args = _parse_cargo_cmd(cmd)

    t_pack = time.monotonic()
    bundle_tgz, file_count = _pack_source_bundle(repo)
    pack_secs = time.monotonic() - t_pack
    bundle_mb = len(bundle_tgz) / (1024 * 1024)
    if len(bundle_tgz) > MAX_BUNDLE_WARN_BYTES:
        sys.stderr.write(
            f"[modal-cargo] WARNING: bundle is {bundle_mb:.2f} MB (> 15 MB target)\n"
        )

    mode = "ephemeral"
    fn = run_cargo
    if not ephemeral:
        try:
            deployed_fn = modal.Function.from_name(APP_NAME, "run_cargo")
            deployed_fn.hydrate()
            fn = deployed_fn
            mode = "deployed"
        except modal.exception.NotFoundError:
            mode = "ephemeral-fallback"

    sys.stderr.write(
        f"[modal-cargo] Dispatching ({mode}): cargo {' '.join(cargo_args)} "
        f"[bundle {bundle_mb:.2f} MB, {file_count} files, pack {pack_secs:.2f}s"
        f"{', postgres=on' if with_postgres else ''}]\n"
    )
    sys.stderr.flush()

    res = fn.remote(
        bundle_tgz=bundle_tgz,
        cargo_args=cargo_args,
        with_postgres=with_postgres,
        clean=clean,
    )

    stdout_text = zlib.decompress(res["stdout_z"]).decode("utf-8", errors="replace")
    stderr_text = zlib.decompress(res["stderr_z"]).decode("utf-8", errors="replace")

    if stdout_text:
        sys.stdout.write(stdout_text)
        if not stdout_text.endswith("\n"):
            sys.stdout.write("\n")
        sys.stdout.flush()
    if stderr_text:
        sys.stderr.write(stderr_text)
        if not stderr_text.endswith("\n"):
            sys.stderr.write("\n")

    stats = res.get("sccache_stats") or {}
    hits = stats.get("cache_hits", 0)
    misses = stats.get("cache_misses", 0)
    wall = time.monotonic() - t_wall
    rc = int(res["returncode"])
    sys.stderr.write(
        f"[modal-cargo] exit={rc} wall={wall:.2f}s cloud={res['elapsed_total']:.2f}s "
        f"(sync={res['elapsed_sync']:.2f}s cargo={res['elapsed_cargo']:.2f}s commit={res['elapsed_commit']:.2f}s) "
        f"container={'warm' if res['warm_container'] else 'cold'} "
        f"offline={'yes' if res['offline'] else 'no'} "
        f"sccache=(hits={hits} misses={misses}) "
        f"cache={res['commit_note']} pg={'on' if res['pg_active'] else 'off'}\n"
    )
    sys.stderr.flush()
    return rc


@app.local_entrypoint()
def main(
    cmd: str = "check --workspace",
    with_postgres: bool = False,
    clean: bool = False,
    ephemeral: bool = False,
    root: str = "",
) -> None:
    rc = _execute_local(
        cmd=cmd,
        with_postgres=with_postgres,
        clean=clean,
        ephemeral=ephemeral,
        root=root,
    )
    if rc != 0:
        raise SystemExit(rc)


def _cli_main() -> int:
    ap = argparse.ArgumentParser(description="Run Cargo commands on CPU-only Modal workers")
    ap.add_argument("--cmd", required=True, help="Cargo subcommand & args, e.g. 'test -p bomcad-erp-core'")
    ap.add_argument("--with-postgres", action="store_true", help="Start temp local Postgres and set TEST_DATABASE_URL")
    ap.add_argument("--clean", action="store_true", help="Wipe container /tmp/target before running")
    ap.add_argument("--root", default="", help="Override repo root path")
    args = ap.parse_args()
    _ensure_lockbox_env()
    return _execute_local(
        cmd=args.cmd,
        with_postgres=args.with_postgres,
        clean=args.clean,
        ephemeral=False,
        root=args.root,
    )


if __name__ == "__main__":
    raise SystemExit(_cli_main())
