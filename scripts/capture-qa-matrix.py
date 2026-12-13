#!/usr/bin/env python3
"""Deterministic cross-client visual QA capture and verification runner.

Pure Python 3 standard library + headless Google Chrome CDP + ``visual-proof``.
Zero third-party Python packages (no Playwright/Selenium/websockets required).

Captures viewports strictly sequentially (one server + one headless Chrome at a
time) to stay safely inside an 8 GB RAM ceiling, writing all PNGs, proof sheets,
1:1 loupe crops, and ``qa-report.json`` strictly to ``--out <dir>`` (never into
the repository root or ``examples/pump-mount/``).

Suites captured:
  1. ``web-desktop`` (1440x900 @1x):
       - Engineering on an isolated temp copy of ``examples/pump-mount``:
         Parts (3D assembly & bracket, Print layer scrubber, Fit with ``Frame``
         viewer button and single ``Fit`` label), Revisions drawer (4 mm -> 6 mm
         proposal with Fit/Slice/Cost evidence & SHA-256 digest), Materials
         (qty 1 ``$52.62`` & qty 2 ``$26.20``), Checks, Changes, Guides.
       - Operations on a clean synthetic VoltTrack FY2026 workspace (with
         ``BOMCAD_HSM_ROOT`` strictly unset): 2x2 Light/Dark x Comfortable/Dense
         Overview matrix, all 11 remaining public Operations routes, Command
         Palette (⌘K), and Part 360° drawer.
       - Books on a single synthetic private sample vault (Light & Dark Review,
         Money out, Money in, Banking, Builds & close), asserting single-vault
         no-chevron rendering (``.books-company-static`` without
         ``#books-vault-select``).
  2. ``web-phone`` (390x844 @2x):
       - Engineering Parts 3D / Fit / Print, Revisions drawer, Materials, Area
         switcher drawer, Operations Overview (Light/Dark) + MES, Books Review.
       - Enforces ``scrollWidth <= innerWidth``, zero console/page errors,
         single ``Fit`` label across light + shadow DOM, ``Frame`` button on
         ``<bomcad-viewer>``, and ``0.20 mm`` clearance verdict above the fold
         above ``Measure fit``.
  3. ``remote`` (Paired Remote PWA ``web/remote/dist/`` at 1280x800 & 390x844 @2x):
       - Serves the real bundled ``web/remote/dist/remote.js`` and ``remote.css``
         against live Pump Mount data and live ``bomcad-server`` revisions proxy,
         verifying single-project chevron suppression, ``Frame`` viewer button,
         selection persistence across ``3D | Print | Fit``, and paired Revisions
         iframe loading.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import http.server
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
PUMP_MOUNT_SAMPLE = REPO_ROOT / "examples" / "pump-mount"
PUMP_WORKER_SCRIPT = REPO_ROOT / "examples" / "agents" / "pump-bracket" / "worker.py"
WEB_ERP_DIR = REPO_ROOT / "web" / "erp"
WEB_REMOTE_DIST_DIR = REPO_ROOT / "web" / "remote" / "dist"

DEFAULT_CHROME_BIN = Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")

# Privacy patterns forbidden from appearing in any public QA screenshot DOM text.
def _build_privacy_patterns() -> tuple[tuple[str, re.Pattern[str]], ...]:
    patterns: list[tuple[str, re.Pattern[str]]] = [
        ("personal_mac_path", re.compile(r"/Users/(?!you/)[A-Za-z0-9._-]+")),
        ("private_org_name", re.compile("homesoda" + "machine", re.IGNORECASE)),
        ("private_org_spend", re.compile(r"51,?830(?:\.18)?")),
    ]
    home_user = (os.environ.get("USER") or Path.home().name or "").strip()
    if home_user and len(home_user) >= 4 and home_user.lower() not in ("you", "root", "runner", "user", "admin"):
        patterns.append(("host_username", re.compile(re.escape(home_user), re.IGNORECASE)))
    return tuple(patterns)


PRIVACY_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = _build_privacy_patterns()

# Synthetic Books CSVs matching web/erp/views/books.js (100% fictional public sample).
_SAMPLE_CHECKING_CSV = "\n".join(
    [
        "date,id,description,amount",
        "2026-06-08,B1,Credit card payment,-300.00",
        "2026-06-18,B2,Card processor deposit,630.00",
        "2026-06-30,B3,Monthly bank service fee,-5.00",
    ]
)
_SAMPLE_CARD_CSV = "\n".join(
    [
        "date,id,description,amount",
        "2026-06-05,C1,Pump Parts Co.,300.00",
        "2026-06-08,C2,Card payment - thank you,-300.00",
    ]
)


@dataclass
class CaptureRecord:
    suite: str
    name: str
    path: str
    url: str
    width: int
    height: int
    scale: float
    theme: str
    density: str
    scroll_width: int = 0
    inner_width: int = 0
    overflow_ok: bool = True
    console_errors: list[str] = field(default_factory=list)
    page_errors: list[str] = field(default_factory=list)
    privacy_violations: list[str] = field(default_factory=list)
    checks: dict[str, Any] = field(default_factory=dict)
    ok: bool = True


# ============================================================================
# Environment & Binary Utilities
# ============================================================================


def sanitized_env() -> dict[str, str]:
    """Return a copy of os.environ with BOMCAD_HSM_ROOT and HSM_* strictly unset."""
    env = dict(os.environ)
    for key in list(env.keys()):
        upper = key.upper()
        if upper == "BOMCAD_HSM_ROOT" or upper.startswith("BOMCAD_HSM_") or upper.startswith("HSM_"):
            env.pop(key, None)
    return env


def find_repo_binary(name: str, explicit: str | None = None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    candidates.append(REPO_ROOT / "target" / "release" / name)
    candidates.append(REPO_ROOT / "target" / "debug" / name)
    which = shutil.which(name)
    if which:
        candidates.append(Path(which))
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand.resolve()
    raise FileNotFoundError(f"Could not locate executable '{name}'.")


def find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def copy_clean_pump_mount(dest: Path) -> Path:
    def _ignore(_cur: str, names: list[str]) -> set[str]:
        return {n for n in names if n in (".bomcad", ".git", "__pycache__", ".DS_Store")}

    shutil.copytree(PUMP_MOUNT_SAMPLE, dest, ignore=_ignore, symlinks=False)
    return dest.resolve()


def check_privacy_text(text: str) -> list[str]:
    hits: list[str] = []
    for label, pattern in PRIVACY_PATTERNS:
        m = pattern.search(text or "")
        if m:
            hits.append(f"{label}: {m.group(0)!r}")
    return hits


# ============================================================================
# Pure-Stdlib RFC 6455 WebSocket & Chrome DevTools Protocol (CDP) Client
# ============================================================================


class _RawWebSocket:
    """Minimal RFC 6455 WebSocket client over stdlib socket for local CDP."""

    def __init__(self, ws_url: str, timeout: float = 30.0) -> None:
        parsed = urllib.parse.urlparse(ws_url)
        if parsed.scheme != "ws":
            raise ValueError(f"Expected ws:// URL, got {ws_url!r}")
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or 80
        resource = parsed.path or "/"
        if parsed.query:
            resource += "?" + parsed.query

        self._sock = socket.create_connection((host, port), timeout=timeout)
        self._sock.settimeout(timeout)
        self._buf = bytearray()

        key = base64.b64encode(os.urandom(16)).decode("ascii")
        handshake = (
            f"GET {resource} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self._sock.sendall(handshake.encode("ascii"))

        header_bytes = self._recv_until(b"\r\n\r\n")
        first_line = header_bytes.split(b"\r\n", 1)[0].decode("latin1")
        if " 101 " not in first_line:
            self.close()
            raise RuntimeError(f"CDP WebSocket upgrade failed: {first_line}")

    def _recv_more(self) -> None:
        chunk = self._sock.recv(65536)
        if not chunk:
            raise ConnectionError("CDP WebSocket closed unexpectedly")
        self._buf.extend(chunk)

    def _recv_until(self, marker: bytes) -> bytes:
        while True:
            idx = self._buf.find(marker)
            if idx >= 0:
                end = idx + len(marker)
                out = bytes(self._buf[:end])
                del self._buf[:end]
                return out
            self._recv_more()

    def _recv_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            self._recv_more()
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _send_frame(self, opcode: int, payload: bytes) -> None:
        mask = os.urandom(4)
        header = bytearray()
        header.append(0x80 | (opcode & 0x0F))
        length = len(payload)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
        self._sock.sendall(bytes(header) + masked)

    def send_text(self, text: str) -> None:
        self._send_frame(0x1, text.encode("utf-8"))

    def recv_text(self) -> str:
        fragments: list[bytes] = []
        while True:
            hdr = self._recv_exact(2)
            fin = bool(hdr[0] & 0x80)
            opcode = hdr[0] & 0x0F
            masked = bool(hdr[1] & 0x80)
            length = hdr[1] & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._recv_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._recv_exact(8))[0]
            mask_key = self._recv_exact(4) if masked else b""
            payload = self._recv_exact(length) if length else b""
            if masked:
                payload = bytes(b ^ mask_key[i & 3] for i, b in enumerate(payload))

            if opcode == 0x9:  # Ping
                self._send_frame(0xA, payload)
                continue
            if opcode == 0xA:  # Pong
                continue
            if opcode == 0x8:  # Close
                raise ConnectionError("CDP WebSocket received CLOSE frame")
            if opcode in (0x0, 0x1, 0x2):
                fragments.append(payload)
                if fin:
                    return b"".join(fragments).decode("utf-8")

    def close(self) -> None:
        try:
            self._send_frame(0x8, b"")
        except Exception:
            pass
        try:
            self._sock.close()
        except Exception:
            pass


class ChromeCdpSession:
    """Single headless Chrome instance driven sequentially over CDP."""

    def __init__(self, chrome_bin: Path, *, timeout: float = 45.0) -> None:
        self.chrome_bin = chrome_bin
        self.timeout = timeout
        self._profile_dir: tempfile.TemporaryDirectory[str] | None = None
        self._proc: subprocess.Popen[bytes] | None = None
        self._ws: _RawWebSocket | None = None
        self._next_id = 1
        self._preload_script_id: str | None = None
        self.console_errors: list[str] = []
        self.page_errors: list[str] = []

    def __enter__(self) -> "ChromeCdpSession":
        self.start()
        return self

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        self.stop()

    def start(self) -> None:
        port = find_free_port()
        self._profile_dir = tempfile.TemporaryDirectory(
            prefix="bomcad-qa-chrome-", ignore_cleanup_errors=True
        )
        cmd = [
            str(self.chrome_bin),
            "--headless=new",
            f"--remote-debugging-port={port}",
            "--remote-allow-origins=*",
            f"--user-data-dir={self._profile_dir.name}",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-default-apps",
            "--disable-extensions",
            "--disable-sync",
            "--disable-translate",
            "--metrics-recording-only",
            "--mute-audio",
            "--hide-scrollbars",
            "--enable-webgl",
            "--ignore-gpu-blocklist",
            "--disable-features=BackForwardCache",
            "--window-size=1440,900",
            "about:blank",
        ]
        self._proc = subprocess.Popen(
            cmd,
            env=sanitized_env(),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

        ws_url = self._wait_for_page_ws(port)
        self._ws = _RawWebSocket(ws_url, timeout=self.timeout)
        self.call("Page.enable")
        self.call("Runtime.enable")
        self.call("Log.enable")

    def _wait_for_page_ws(self, port: int) -> str:
        deadline = time.monotonic() + 25.0
        list_url = f"http://127.0.0.1:{port}/json/list"
        while time.monotonic() < deadline:
            if self._proc and self._proc.poll() is not None:
                raise RuntimeError(f"Headless Chrome exited prematurely ({self._proc.returncode})")
            try:
                with urllib.request.urlopen(list_url, timeout=1.5) as resp:
                    targets = json.loads(resp.read().decode("utf-8"))
                for tgt in targets:
                    if tgt.get("type") == "page" and tgt.get("webSocketDebuggerUrl"):
                        return str(tgt["webSocketDebuggerUrl"])
            except Exception:
                pass
            time.sleep(0.15)
        raise TimeoutError("Timed out waiting for headless Chrome DevTools endpoint")

    def reset_errors(self) -> None:
        self.console_errors.clear()
        self.page_errors.clear()

    def _record_event(self, msg: dict[str, Any]) -> None:
        method = msg.get("method")
        params = msg.get("params") or {}
        if method == "Runtime.exceptionThrown":
            details = params.get("exceptionDetails") or {}
            exc = details.get("exception") or {}
            desc = exc.get("description") or details.get("text") or "Uncaught exception"
            self.page_errors.append(str(desc))
        elif method == "Runtime.consoleAPICalled":
            if params.get("type") == "error":
                args = params.get("args") or []
                parts = [
                    str(a.get("value") if "value" in a else a.get("description") or a.get("type"))
                    for a in args
                ]
                self.console_errors.append(" ".join(parts))
        elif method == "Log.entryAdded":
            entry = params.get("entry") or {}
            if entry.get("level") == "error":
                url = entry.get("url") or ""
                text = entry.get("text") or "Browser error"
                # Ignore benign favicon 404 noise if server doesn't ship /favicon.ico.
                if "favicon.ico" in url:
                    return
                self.console_errors.append(f"{text} ({url})" if url else str(text))

    def call(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        if not self._ws:
            raise RuntimeError("CDP session is not connected")
        req_id = self._next_id
        self._next_id += 1
        payload: dict[str, Any] = {"id": req_id, "method": method}
        if params:
            payload["params"] = params
        self._ws.send_text(json.dumps(payload))

        while True:
            raw = self._ws.recv_text()
            msg = json.loads(raw)
            if "id" in msg and msg["id"] == req_id:
                if "error" in msg:
                    raise RuntimeError(f"CDP {method} failed: {msg['error']}")
                return msg.get("result") or {}
            if "method" in msg:
                self._record_event(msg)

    def set_viewport(self, width: int, height: int, *, scale: float = 1.0, mobile: bool = False) -> None:
        self.call(
            "Emulation.setDeviceMetricsOverride",
            {
                "width": width,
                "height": height,
                "deviceScaleFactor": scale,
                "mobile": mobile,
                "screenWidth": width,
                "screenHeight": height,
            },
        )

    def set_color_scheme(self, theme: str) -> None:
        self.call(
            "Emulation.setEmulatedMedia",
            {"features": [{"name": "prefers-color-scheme", "value": "dark" if theme == "dark" else "light"}]},
        )

    def set_preload_script(self, source: str | None) -> None:
        if self._preload_script_id:
            try:
                self.call(
                    "Page.removeScriptToEvaluateOnNewDocument",
                    {"identifier": self._preload_script_id},
                )
            except Exception:
                pass
            self._preload_script_id = None
        if source:
            res = self.call("Page.addScriptToEvaluateOnNewDocument", {"source": source})
            self._preload_script_id = res.get("identifier")

    def navigate(self, url: str) -> None:
        self.call("Page.navigate", {"url": url})

    def eval_js(self, expression: str, *, await_promise: bool = True) -> Any:
        res = self.call(
            "Runtime.evaluate",
            {
                "expression": expression,
                "awaitPromise": await_promise,
                "returnByValue": True,
            },
        )
        if "exceptionDetails" in res:
            details = res["exceptionDetails"]
            exc = details.get("exception") or {}
            raise RuntimeError(f"JS evaluation error: {exc.get('description') or details.get('text')}")
        return (res.get("result") or {}).get("value")

    def wait_for(self, predicate_js: str, *, timeout: float = 15.0, interval: float = 0.2) -> bool:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                if self.eval_js(f"Boolean({predicate_js})", await_promise=False):
                    return True
            except Exception:
                pass
            time.sleep(interval)
        return False

    def screenshot(self, dest_path: Path) -> None:
        res = self.call("Page.captureScreenshot", {"format": "png", "fromSurface": True})
        data = base64.b64decode(res["data"])
        dest_path.parent.mkdir(parents=True, exist_ok=True)
        dest_path.write_bytes(data)

    def stop(self) -> None:
        if self._ws:
            try:
                self.call("Browser.close")
            except Exception:
                pass
            self._ws.close()
            self._ws = None
        if self._proc:
            try:
                self._proc.terminate()
                self._proc.wait(timeout=5)
            except Exception:
                try:
                    self._proc.kill()
                    self._proc.wait(timeout=3)
                except Exception:
                    pass
            self._proc = None
        if self._profile_dir:
            try:
                self._profile_dir.cleanup()
            except Exception:
                pass
            self._profile_dir = None


# ============================================================================
# Local bomcad-server Lifecycle & Synthetic Fixture Seeding
# ============================================================================


class ManagedBomcadServer:
    """Starts and cleanly terminates a local ``bomcad-server`` with HSM env unset."""

    def __init__(
        self,
        server_bin: Path,
        workspace: Path,
        *,
        default_role: str = "admin",
        web_dir: Path = WEB_ERP_DIR,
    ) -> None:
        self.server_bin = server_bin
        self.workspace = workspace.resolve()
        self.default_role = default_role
        self.web_dir = web_dir.resolve()
        self.port = find_free_port()
        self.base_url = f"http://127.0.0.1:{self.port}"
        self._proc: subprocess.Popen[bytes] | None = None

    def __enter__(self) -> "ManagedBomcadServer":
        cmd = [
            str(self.server_bin),
            "--workspace",
            str(self.workspace),
            "--host",
            "127.0.0.1",
            "--port",
            str(self.port),
            "--web-dir",
            str(self.web_dir),
            "--default-role",
            self.default_role,
        ]
        self._proc = subprocess.Popen(
            cmd,
            env=sanitized_env(),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        deadline = time.monotonic() + 20.0
        health_url = f"{self.base_url}/api/health"
        while time.monotonic() < deadline:
            if self._proc.poll() is not None:
                raise RuntimeError(f"bomcad-server exited prematurely ({self._proc.returncode})")
            try:
                with urllib.request.urlopen(health_url, timeout=1.5) as resp:
                    if resp.status == 200:
                        return self
            except Exception:
                pass
            time.sleep(0.15)
        self.__exit__(None, None, None)
        raise TimeoutError(f"Timed out waiting for bomcad-server at {health_url}")

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        if self._proc:
            try:
                self._proc.terminate()
                self._proc.wait(timeout=5)
            except Exception:
                try:
                    self._proc.kill()
                    self._proc.wait(timeout=3)
                except Exception:
                    pass
            self._proc = None


def http_json(
    url: str,
    *,
    method: str = "GET",
    body: dict[str, Any] | None = None,
    headers: dict[str, str] | None = None,
) -> tuple[int, dict[str, Any]]:
    req_headers = {"Accept": "application/json", **(headers or {})}
    data: bytes | None = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        req_headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=req_headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=20) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(raw)
        except Exception:
            parsed = {"ok": False, "error": raw}
        return err.code, parsed


def seed_pump_revision_if_empty(
    base_url: str,
    pump_dir: Path,
    *,
    bomcad_bin: Path,
    revisions_bin: Path,
    no_slicer: bool = False,
) -> None:
    """Ensure ``pump_dir/.bomcad/revisions.sqlite`` has a real 4 mm -> 6 mm proposal on PM-0003."""
    status, payload = http_json(
        f"{base_url}/api/engineering/revisions?part=PM-0003",
        headers={"X-Bomcad-Role": "engineer", "X-Bomcad-Actor": "qa-engineer"},
    )
    if status == 200 and payload.get("ok"):
        reqs = (payload.get("data") or {}).get("requests") or []
        if any(r.get("status") in ("proposed", "approved") for r in reqs):
            return

    status, created = http_json(
        f"{base_url}/api/engineering/revisions",
        method="POST",
        headers={"X-Bomcad-Role": "engineer", "X-Bomcad-Actor": "qa-engineer"},
        body={
            "action": "request",
            "part": "PM-0003",
            "prompt": "thicken bracket foot from 4 mm to 6 mm",
            "constraints": "preserve 0.20 mm pump fit and 1.50 mm cover clearance; keep unit cost under $60",
        },
    )
    if status != 200 or not created.get("ok"):
        raise RuntimeError(f"Failed to create seed revision request: HTTP {status} {created}")

    cmd = [
        sys.executable,
        str(PUMP_WORKER_SCRIPT),
        "--project",
        str(pump_dir),
        "--once",
        "--bomcad-bin",
        str(bomcad_bin),
        "--bomcad-revisions-bin",
        str(revisions_bin),
    ]
    if no_slicer:
        cmd.append("--no-slicer")
    proc = subprocess.run(cmd, env=sanitized_env(), capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        raise RuntimeError(
            f"Pump-bracket worker failed seeding revision proposal ({proc.returncode}): {proc.stderr or proc.stdout}"
        )


def seed_synthetic_books_vault(base_url: str, slug: str = "sample-pump-shop") -> None:
    """Create ONE clean synthetic private Books vault via live /api/books/op/* endpoints."""
    hdrs = {"X-Bomcad-Role": "admin", "X-Bomcad-Actor": "qa-owner"}
    status, vaults = http_json(f"{base_url}/api/books/vaults", headers=hdrs)
    if status == 200 and vaults.get("ok"):
        existing = (vaults.get("data") or {}).get("vaults") or []
        if existing:
            return

    steps: list[tuple[str, dict[str, Any]]] = [
        (
            "books.vault.create",
            {
                "vault": slug,
                "company_code": "PUMP01",
                "legal_name": "Fictional Pump Shop LLC (Sample)",
                "currency": "USD",
                "fiscal_year_start_month": 1,
                "linked_cad_project": "examples/pump-mount",
                "country_iso2": "US",
            },
        ),
        (
            "books.opening.record",
            {
                "vault": slug,
                "entry_id": "OPEN-2026-06",
                "date": "2026-06-01",
                "memo": "Opening checking cash",
                "lines": [
                    {"account": "1100", "amount": "1000.00"},
                    {"account": "3000", "amount": "1000.00"},
                ],
            },
        ),
        (
            "books.po.create",
            {
                "vault": slug,
                "po_id": "PO1",
                "date": "2026-06-02",
                "vendor_id": "V-PUMP",
                "vendor_name": "Pump Parts Co.",
                "part_id": "PUMP-A",
                "description": "Pump Housing Assembly",
                "quantity": "12",
                "unit_price": "25.00",
            },
        ),
        (
            "books.po.receive",
            {
                "vault": slug,
                "receipt_id": "REC1",
                "po_id": "PO1",
                "date": "2026-06-03",
                "lot_id": "LOT1",
                "quantity": "12",
            },
        ),
        (
            "books.bills.record",
            {
                "vault": slug,
                "bill_id": "BILL1",
                "date": "2026-06-04",
                "due_date": "2026-06-19",
                "vendor_id": "V-PUMP",
                "vendor_name": "Pump Parts Co.",
                "printed_reference": "BILL1",
                "receipt_id": "REC1",
                "description": "Pump parts lot LOT1",
                "amount": "300.00",
            },
        ),
        (
            "books.bills.pay",
            {
                "vault": slug,
                "payment_id": "CP1",
                "bill_id": "BILL1",
                "vendor_id": "V-PUMP",
                "date": "2026-06-05",
                "amount": "300.00",
                "pay_from_account": "2050",
                "reference": "Card payment",
            },
        ),
        (
            "books.transfer.record",
            {
                "vault": slug,
                "transfer_id": "CARDPAY1",
                "date": "2026-06-08",
                "from_account": "1100",
                "to_account": "2050",
                "amount": "300.00",
                "memo": "Pay business credit card",
            },
        ),
        (
            "books.builds.record",
            {
                "vault": slug,
                "work_order_id": "WO1",
                "date": "2026-06-10",
                "component_part": "PUMP-A",
                "component_lot": "LOT1",
                "finished_part": "MOUNT-ASSY",
                "revision": "R1",
                "units": "8",
                "component_qty_per_unit": "1",
                "serials": ["M01", "M02", "M03", "M04", "M05", "M06", "M07", "M08"],
            },
        ),
        (
            "books.shipments.record",
            {
                "vault": slug,
                "shipment_id": "SHIP1",
                "work_order_id": "WO1",
                "date": "2026-06-12",
                "units": "8",
            },
        ),
        (
            "books.invoices.create",
            {
                "vault": slug,
                "invoice_id": "INV1",
                "date": "2026-06-12",
                "due_date": "2026-07-12",
                "customer_id": "C-RIVER",
                "customer_name": "Riverworks Lab",
                "shipment_id": "SHIP1",
                "lines": [
                    {
                        "part_id": "MOUNT-ASSY",
                        "description": "Pump Mount Assembly (Rev R1)",
                        "quantity": "8",
                        "unit_price": "75.00",
                        "is_service": False,
                    }
                ],
                "tax_amount": "48.00",
                "tax_note": "Illustrative 8% sales tax",
            },
        ),
        (
            "books.payments.collect",
            {
                "vault": slug,
                "payment_id": "PAY1",
                "invoice_id": "INV1",
                "date": "2026-06-15",
                "amount": "648.00",
                "deposit_account": "1150",
                "reference": "Card checkout",
            },
        ),
        (
            "books.payments.payout",
            {
                "vault": slug,
                "payout_id": "DEP1",
                "date": "2026-06-18",
                "bank_account": "1100",
                "processor_account": "1150",
                "fee_account": "6200",
                "gross_collected": "648.00",
                "fee_amount": "18.00",
                "net_deposit": "630.00",
                "reference": "Processor payout",
            },
        ),
        (
            "books.statements.import",
            {
                "vault": slug,
                "account_code": "1100",
                "format": "csv",
                "source_label": "checking-june-2026.csv",
                "statement_id": "STMT-CHK-2026-06",
                "period_start": "2026-06-01",
                "period_end": "2026-06-30",
                "raw_content": _SAMPLE_CHECKING_CSV,
                "opening_balance": "1000.00",
                "closing_balance": "1325.00",
            },
        ),
        (
            "books.statements.import",
            {
                "vault": slug,
                "account_code": "2050",
                "format": "csv",
                "source_label": "card-june-2026.csv",
                "statement_id": "STMT-CRD-2026-06",
                "period_start": "2026-06-01",
                "period_end": "2026-06-30",
                "raw_content": _SAMPLE_CARD_CSV,
                "opening_balance": "0.00",
                "closing_balance": "0.00",
            },
        ),
    ]
    for op, body in steps:
        code, reply = http_json(
            f"{base_url}/api/books/op/{op}",
            method="POST",
            headers=hdrs,
            body={**body, "confirmed": True},
        )
        if code != 200 or not reply.get("ok"):
            raise RuntimeError(f"Failed seeding synthetic Books vault ({op}): HTTP {code} {reply}")


# ============================================================================
# DOM Inspection Helpers (JS Snippets Executed in Chrome)
# ============================================================================

_DOM_AUDIT_JS = r"""
(() => {
  const isVisible = (el) => {
    if (!el || el.hidden) return false;
    const style = getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden" || Number(style.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0.5 && r.height > 0.5;
  };

  const fitExactLabels = [];
  const viewerFrameButtons = [];
  const allTextParts = [document.body ? (document.body.innerText || "") : ""];

  const scanRoot = (root) => {
    const nodes = root.querySelectorAll("button, a, label, h1, h2, h3, [role='tab'], [role='radio']");
    for (const el of nodes) {
      if (!isVisible(el)) continue;
      // Direct label text (for <label> exclude option text of nested <select>).
      let txt = "";
      if (el.tagName === "LABEL") {
        for (const ch of el.childNodes) {
          if (ch.nodeType === Node.TEXT_NODE) txt += ch.textContent || "";
        }
      } else {
        txt = el.textContent || "";
      }
      const trimmed = txt.trim();
      if (trimmed === "Fit") {
        fitExactLabels.push({ tag: el.tagName, cls: el.className || "", dataView: el.dataset?.view || "" });
      }
    }
    for (const viewer of root.querySelectorAll("bomcad-viewer")) {
      if (viewer.shadowRoot) {
        allTextParts.push(viewer.shadowRoot.textContent || "");
        const btn = viewer.shadowRoot.querySelector('[data-act="fit"]');
        if (btn) {
          viewerFrameButtons.push((btn.textContent || "").trim());
        }
        scanRoot(viewer.shadowRoot);
      }
    }
  };
  scanRoot(document);

  const rectOf = (sel) => {
    const el = document.querySelector(sel);
    if (!el || !isVisible(el)) return null;
    const r = el.getBoundingClientRect();
    return { top: Math.round(r.top), bottom: Math.round(r.bottom), left: Math.round(r.left), right: Math.round(r.right), width: Math.round(r.width), height: Math.round(r.height) };
  };

  const gapEl = document.querySelector(".eng-gap");
  const measureHeading = Array.from(document.querySelectorAll(".eng-panel h3")).find(h => (h.textContent || "").trim() === "Measure fit");
  const measureRect = measureHeading && isVisible(measureHeading) ? measureHeading.getBoundingClientRect() : null;

  return {
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
    innerHeight: window.innerHeight,
    text: allTextParts.join("\n"),
    fitExactCount: fitExactLabels.length,
    fitExactLabels,
    viewerFrameButtons,
    booksSelectVisible: isVisible(document.querySelector("#books-vault-select")),
    booksStaticVisible: isVisible(document.querySelector(".books-company-static")),
    engHeaderRect: rectOf(".eng-header"),
    engModesRect: rectOf(".eng-modes"),
    engViewportRect: rectOf(".eng-viewport"),
    engGapRect: rectOf(".eng-gap"),
    engGapText: gapEl ? (gapEl.textContent || "").trim() : "",
    measureHeadingTop: measureRect ? Math.round(measureRect.top) : null,
    remoteProjectCaretVisible: isVisible(document.querySelector(".bc-select-caret")),
  };
})()
"""


def _configure_web_erp_prefs(
    cdp: ChromeCdpSession,
    _base_url: str,
    *,
    theme: str,
    density: str,
    role: str,
) -> None:
    cdp.set_color_scheme(theme)
    cdp.set_preload_script(
        f"""
        (() => {{
          if (location.protocol !== "http:" && location.protocol !== "https:") return;
          try {{
            localStorage.setItem("bomcad.erp.themeMode", {json.dumps(theme)});
            localStorage.setItem("bomcad.erp.theme", {json.dumps(theme)});
            localStorage.setItem("bomcad.erp.density", {json.dumps(density)});
            localStorage.setItem("bomcad.erp.role", {json.dumps(role)});
            localStorage.setItem("bomcad.erp.sidebarCollapsed", "0");
          }} catch {{}}
          try {{
            const OrigES = window.EventSource;
            if (typeof OrigES === "function" && !window.__qaEventSourceWrapped) {{
              window.__qaEventSourceWrapped = true;
              const openStreams = new Set();
              window.__qaCloseStreams = () => {{
                for (const s of Array.from(openStreams)) {{
                  try {{ s.close(); }} catch {{}}
                  openStreams.delete(s);
                }}
              }};
              window.EventSource = function QaEventSource(url, config) {{
                const inst = new OrigES(url, config);
                openStreams.add(inst);
                const origClose = inst.close.bind(inst);
                inst.close = () => {{
                  openStreams.delete(inst);
                  return origClose();
                }};
                return inst;
              }};
              window.EventSource.prototype = OrigES.prototype;
              window.EventSource.CONNECTING = OrigES.CONNECTING;
              window.EventSource.OPEN = OrigES.OPEN;
              window.EventSource.CLOSED = OrigES.CLOSED;
              window.addEventListener("pagehide", window.__qaCloseStreams);
              window.addEventListener("beforeunload", window.__qaCloseStreams);
            }}
          }} catch {{}}
        }})();
        """
    )


def _capture_page(
    cdp: ChromeCdpSession,
    *,
    suite: str,
    name: str,
    out_file: Path,
    url: str,
    width: int,
    height: int,
    scale: float,
    theme: str,
    density: str,
    wait_js: str,
    extra_action_js: str | None = None,
    post_wait_js: str | None = None,
    settle_seconds: float = 0.6,
    custom_checks: dict[str, bool] | None = None,
    assert_phone_fit_fold: bool = False,
    assert_single_fit: bool = False,
    assert_viewer_frame: bool = False,
    assert_books_no_chevron: bool = False,
    assert_remote_no_chevron: bool = False,
) -> CaptureRecord:
    # Close any live SSE EventSource streams before navigating away so Chrome's
    # 6-connection HTTP/1.1 per-origin pool never saturates across captures.
    try:
        cdp.eval_js("window.__qaCloseStreams?.()", await_promise=False)
    except Exception:
        pass
    # Navigate through about:blank first so WebGL contexts, drawers, and SPA hash
    # caches reset deterministically between captures (no stale DOM or context cap).
    cdp.navigate("about:blank")
    cdp.wait_for("location.href === 'about:blank'", timeout=5.0, interval=0.05)
    cdp.reset_errors()
    cdp.navigate(url)
    cdp.wait_for("location.href !== 'about:blank' && document.readyState === 'complete'", timeout=15.0)
    wait_ok = cdp.wait_for(wait_js, timeout=20.0)

    post_wait_ok = True
    if extra_action_js:
        cdp.eval_js(extra_action_js, await_promise=True)
        if post_wait_js:
            post_wait_ok = cdp.wait_for(post_wait_js, timeout=15.0)

    time.sleep(settle_seconds)
    audit = cdp.eval_js(_DOM_AUDIT_JS, await_promise=False) or {}
    cdp.screenshot(out_file)

    scroll_w = int(audit.get("scrollWidth") or 0)
    inner_w = int(audit.get("innerWidth") or width)
    overflow_ok = scroll_w <= inner_w + 1
    privacy_hits = check_privacy_text(str(audit.get("text") or ""))

    checks: dict[str, Any] = dict(custom_checks or {})
    checks["wait_ready"] = bool(wait_ok and post_wait_ok)
    if assert_viewer_frame:
        btns = audit.get("viewerFrameButtons") or []
        checks["viewer_frame_button"] = bool(btns) and all(b == "Frame" for b in btns)
    if assert_single_fit:
        checks["single_fit_label"] = audit.get("fitExactCount") == 1
        checks["fit_label_count"] = audit.get("fitExactCount")
    if assert_phone_fit_fold:
        gap_rect = audit.get("engGapRect")
        gap_text = str(audit.get("engGapText") or "")
        measure_top = audit.get("measureHeadingTop")
        inner_h = int(audit.get("innerHeight") or height)
        checks["clearance_020_present"] = "0.20 mm" in gap_text
        checks["clearance_above_fold"] = bool(gap_rect and gap_rect["bottom"] <= inner_h)
        checks["clearance_above_measure_fit"] = bool(
            gap_rect and measure_top is not None and gap_rect["top"] < measure_top
        )
    if assert_books_no_chevron:
        checks["books_single_vault_no_chevron"] = (
            bool(audit.get("booksStaticVisible")) and not bool(audit.get("booksSelectVisible"))
        )
    if assert_remote_no_chevron:
        checks["remote_single_project_no_chevron"] = not bool(audit.get("remoteProjectCaretVisible"))

    bool_checks_ok = all(v is True for v in checks.values() if isinstance(v, bool))
    ok = (
        overflow_ok
        and not cdp.console_errors
        and not cdp.page_errors
        and not privacy_hits
        and bool_checks_ok
    )

    return CaptureRecord(
        suite=suite,
        name=name,
        path=str(out_file),
        url=url,
        width=width,
        height=height,
        scale=scale,
        theme=theme,
        density=density,
        scroll_width=scroll_w,
        inner_width=inner_w,
        overflow_ok=overflow_ok,
        console_errors=list(cdp.console_errors),
        page_errors=list(cdp.page_errors),
        privacy_violations=privacy_hits,
        checks=checks,
        ok=ok,
    )


# ============================================================================
# Paired Remote PWA Local QA Harness (serves real web/remote/dist/)
# ============================================================================


def _collect_pump_remote_snapshot(
    pump_dir: Path, bomcad_bin: Path, server_base: str, render_cache_dir: Path
) -> dict[str, Any]:
    """Build real Pump Mount RPC payloads & rendered PNGs from ``bomcad --no-daemon`` + live ``bomcad-server``."""

    def _run_bomcad(root: Path, *args: str) -> dict[str, Any]:
        proc = subprocess.run(
            [str(bomcad_bin), "--no-daemon", "--json", "--root", str(root), *args],
            env=sanitized_env(),
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode not in (0, 1):
            raise RuntimeError(f"bomcad {' '.join(args)} failed: {proc.stderr or proc.stdout}")
        return json.loads(proc.stdout).get("result") or {}

    _, eng_reply = http_json(f"{server_base}/api/engineering", headers={"X-Bomcad-Role": "engineer"})
    eng_data = eng_reply.get("data") or {}
    checks_res = _run_bomcad(pump_dir, "checks")
    bom_res = _run_bomcad(pump_dir, "bom", "PM-0001", "plan=1", "quantity=1")
    bom_q2_res = _run_bomcad(pump_dir, "bom", "PM-0001", "plan=1", "quantity=2")
    print_res = _run_bomcad(pump_dir, "print", "PM-0003")
    fit_pump_bracket = _run_bomcad(pump_dir, "fit", "PM-0003", "fit=pump-on-bracket")
    fit_cover_pump = _run_bomcad(pump_dir, "fit", "PM-0006", "fit=cover-over-pump")

    # Render real part thumbnails + fit clearance maps in a scratch copy so pump_dir stays 100% read-only.
    render_cache_dir.mkdir(parents=True, exist_ok=True)
    thumbs: dict[str, str] = {}
    renders: dict[str, str] = {}
    with tempfile.TemporaryDirectory(prefix="bomcad-remote-render-") as rtmp:
        r_copy = copy_clean_pump_mount(Path(rtmp) / "pump")
        for p in eng_data.get("parts") or []:
            pid = str(p.get("id") or "")
            if not pid or not p.get("model_url"):
                continue
            try:
                pic = _run_bomcad(r_copy, "picture", "3d", pid, "width=320", "height=240")
                src_out = Path(str(pic.get("out") or ""))
                if src_out.is_file():
                    dst = render_cache_dir / f"thumb-{pid}.png"
                    shutil.move(str(src_out), str(dst))
                    thumbs[pid] = str(dst)
            except Exception:
                pass
        for fid in ("pump-on-bracket", "cover-over-pump"):
            try:
                pic = _run_bomcad(r_copy, "picture", "fit", fid, "width=800", "height=600", "map=true")
                src_out = Path(str(pic.get("out") or ""))
                if src_out.is_file():
                    dst = render_cache_dir / f"fit-{fid}.png"
                    shutil.move(str(src_out), str(dst))
                    renders[fid] = str(dst)
            except Exception:
                pass

    parts_items = []
    for p in eng_data.get("parts") or []:
        views = []
        if p.get("model_url"):
            views.append("3d")
        if p.get("print"):
            views.append("print")
        if len(p.get("scene_solids") or []) > 1:
            views.append("fit")
        parts_items.append(
            {
                "name": p["id"],
                "title": p.get("name") or p["id"],
                "kind": p.get("kind") or "made",
                "description": p.get("description") or "",
                "views": views,
                "marks": {
                    "print": bool(p.get("print")),
                    "failing": False,
                    "assembly": p.get("kind") == "assembly",
                },
            }
        )

    return {
        "project": eng_data.get("project") or "Pump mount",
        "parts": parts_items,
        "checks": checks_res.get("checks") or [],
        "counts": checks_res.get("counts") or {},
        "bom": bom_res,
        "bom_q2": bom_q2_res,
        "print": print_res,
        "fits": {
            "pump-on-bracket": fit_pump_bracket,
            "cover-over-pump": fit_cover_pump,
        },
        "thumbs": thumbs,
        "renders": renders,
    }


def _build_remote_harness_html(snapshot: dict[str, Any]) -> str:
    snap_json = json.dumps(snapshot)
    return f"""<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Bomcad Remote QA Harness</title>
  <link rel="stylesheet" href="/dist/remote.css">
</head>
<body>
  <div id="root"></div>
  <script type="module">
    import {{ mount }} from "/dist/remote.js";
    const SNAP = {snap_json};
    const params = new URLSearchParams(location.search);
    const grantMode = params.get("grant") || "revisions";
    const themePref = params.get("theme") || "light";
    try {{ localStorage.setItem("bomcad.remote.theme", themePref); }} catch {{}}

    const tunnel = {{
      async call(method, req = {{}}) {{
        if (method === "projects.list") {{
          return {{
            host_name: "Studio Mac",
            projects: [
              {{
                project: "pump-mount",
                name: SNAP.project,
                counts: {{ parts: SNAP.parts.length, fits: 2, changes: 1, guides: 1 }},
                standing: {{ checks: SNAP.checks.length, fail: 0 }},
              }},
            ],
          }};
        }}
        if (method === "parts.list") {{
          return {{ sections: [{{ title: "Parts", items: SNAP.parts }}] }};
        }}
        if (method === "checks.list") {{
          return {{ checks: SNAP.checks, counts: SNAP.counts }};
        }}
        if (method === "build.plan" || method === "bom") {{
          if (Number(req?.quantity) === 2 && SNAP.bom_q2) return SNAP.bom_q2;
          return SNAP.bom;
        }}
        if (method === "print.summary") {{
          return SNAP.print;
        }}
        if (method === "fit.choices") {{
          return {{
            fits: [
              {{ id: "pump-on-bracket", name: "Pump bolted to the bracket", state: "pass" }},
              {{ id: "cover-over-pump", name: "Cover clears the pump", state: "pass" }},
            ],
            neighbours: ["pump", "bracket", "cover", "base"],
          }};
        }}
        if (method === "fit.measure") {{
          const fid = req?.fit || req?.name || "pump-on-bracket";
          if (fid === "cover-over-pump" && SNAP.fits?.["cover-over-pump"]) {{
            return SNAP.fits["cover-over-pump"];
          }}
          if (SNAP.fits?.["pump-on-bracket"]) {{
            return SNAP.fits["pump-on-bracket"];
          }}
          return {{
            a: "pump",
            b: "bracket",
            state: "fits",
            least: {{ mm: 0.2 }},
            interference_mm3: 0.0,
            meant: [0.05, 0.3],
            travel: {{ free_mm: 100.0, meant_mm: null }},
            summary: "Fits. Least clearance 0.200 mm (meant 0.05 to 0.30).",
          }};
        }}
        if (method === "changes.list") {{
          return {{
            changes: [
              {{
                id: "2026-12-10-0930-thicker-foot",
                title: "Thicker bracket foot (3 mm to 4 mm)",
                date: "2026-12-10",
                summary: "Increased bracket foot thickness from 3 mm to 4 mm.",
              }},
            ],
          }};
        }}
        if (method === "guides.list") {{
          return {{ guides: [{{ name: "docs/assembly.pdf", title: "Assembly guide" }}] }};
        }}
        if (method === "part.details" || method === "view.details") {{
          const partName = req?.name || req?.view?.name || "PM-0003";
          const found = SNAP.parts.find((p) => p.name === partName) || SNAP.parts[0];
          return {{
            title: found?.title || partName,
            subtitle: found?.name || partName,
            sections: [
              {{
                title: "Part",
                rows: [
                  {{ label: "ID", value: found?.name || partName }},
                  {{ label: "Kind", value: found?.kind || "made" }},
                  {{ label: "Notes", value: found?.description || "" }},
                ],
              }},
            ],
          }};
        }}
        if (method === "versions.list") {{
          return {{ versions: [] }};
        }}
        if (method === "app.access") {{
          if (grantMode === "none") return {{ operations: null, books: null, vault: null, companies: [], plants: [], revisions: false }};
          return {{ operations: "engineer", books: null, vault: null, companies: [], plants: [], revisions: true }};
        }}
        if (method === "app.request") {{
          const resp = await fetch("/proxy-api", {{
            method: "POST",
            headers: {{ "Content-Type": "application/json" }},
            body: JSON.stringify(req),
          }});
          return await resp.json();
        }}
        if (method === "mac.open") {{
          return {{ ok: true }};
        }}
        return {{}};
      }},
      async getAsset(assetPath) {{
        const resp = await fetch("/asset?p=" + encodeURIComponent(assetPath));
        const buf = new Uint8Array(await resp.arrayBuffer());
        return {{ bytes: buf, contentType: resp.headers.get("Content-Type") || "application/octet-stream" }};
      }},
      onEvent() {{ return () => {{}}; }},
      onStatus() {{ return () => {{}}; }},
      reconnect() {{}},
      unpair() {{}},
    }};

    const handle = mount(document.getElementById("root"), tunnel, {{
      hostName: "Studio Mac",
      label: "QA Device",
    }});
    window.__bomcadRemoteReady = false;
    await handle.ready;
    window.__bomcadRemoteReady = true;
  </script>
</body>
</html>
"""


class ManagedRemoteHarnessServer:
    """Serves real ``web/remote/dist/`` + live Pump Mount assets & revision proxy on localhost."""

    def __init__(self, pump_dir: Path, bomcad_server_url: str, snapshot: dict[str, Any]) -> None:
        self.pump_dir = pump_dir.resolve()
        self.bomcad_server_url = bomcad_server_url
        self.thumbs: dict[str, Path] = {k: Path(v) for k, v in (snapshot.get("thumbs") or {}).items()}
        self.renders: dict[str, Path] = {k: Path(v) for k, v in (snapshot.get("renders") or {}).items()}
        # Strip host filesystem paths before serializing SNAP into browser HTML (privacy hygiene).
        public_snap = {k: v for k, v in snapshot.items() if k not in ("thumbs", "renders")}
        self.html = _build_remote_harness_html(public_snap).encode("utf-8")
        self.port = find_free_port()
        self.base_url = f"http://127.0.0.1:{self.port}"
        self._httpd: http.server.ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None

    def __enter__(self) -> "ManagedRemoteHarnessServer":
        pump_dir = self.pump_dir
        html_bytes = self.html
        upstream = self.bomcad_server_url
        thumbs_map = self.thumbs
        renders_map = self.renders

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, _fmt: str, *_args: Any) -> None:
                pass

            def _send(self, code: int, body: bytes, content_type: str) -> None:
                self.send_response(code)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:  # noqa: N802
                parsed = urllib.parse.urlparse(self.path)
                if parsed.path in ("/", "/qa-remote.html"):
                    self._send(200, html_bytes, "text/html; charset=utf-8")
                    return
                if parsed.path.startswith("/dist/"):
                    rel = parsed.path.removeprefix("/dist/")
                    target = (WEB_REMOTE_DIST_DIR / rel).resolve()
                    if target.is_file() and target.is_relative_to(WEB_REMOTE_DIST_DIR.resolve()):
                        ctype = (
                            "application/javascript; charset=utf-8"
                            if target.suffix == ".js"
                            else "text/css; charset=utf-8"
                            if target.suffix == ".css"
                            else "application/json; charset=utf-8"
                        )
                        self._send(200, target.read_bytes(), ctype)
                        return
                    self._send(404, b"Not found", "text/plain")
                    return
                if parsed.path == "/asset":
                    qs = urllib.parse.parse_qs(parsed.query)
                    raw_p = (qs.get("p") or [""])[0]
                    if raw_p.startswith("/api/thumb"):
                        sub = urllib.parse.parse_qs(urllib.parse.urlparse(raw_p).query)
                        name = (sub.get("name") or [""])[0]
                        png = thumbs_map.get(name) or thumbs_map.get("PM-0001")
                        if png and png.is_file():
                            self._send(200, png.read_bytes(), "image/png")
                            return
                    if raw_p.startswith("/api/render"):
                        png = renders_map.get("pump-on-bracket")
                        if "cover-over-pump" in raw_p and "cover-over-pump" in renders_map:
                            png = renders_map["cover-over-pump"]
                        if png and png.is_file():
                            self._send(200, png.read_bytes(), "image/png")
                            return
                    if raw_p.startswith("/api/scene"):
                        asset = pump_dir / "cad" / "pump-mount.mesh"
                        self._send(200, asset.read_bytes(), "application/octet-stream")
                        return
                    if raw_p.startswith("/api/guide"):
                        asset = pump_dir / "docs" / "assembly.pdf"
                        self._send(200, asset.read_bytes(), "application/pdf")
                        return
                    if raw_p.startswith("/api/change-pic"):
                        asset = pump_dir / "changes" / "2026-12-10-0930-thicker-foot" / "1-after.png"
                        if asset.is_file():
                            self._send(200, asset.read_bytes(), "image/png")
                            return
                    # Default fallback: pump-mount.mesh for 3D stage requests.
                    asset = pump_dir / "cad" / "pump-mount.mesh"
                    self._send(200, asset.read_bytes(), "application/octet-stream")
                    return
                self._send(404, b"Not found", "text/plain")

            def do_POST(self) -> None:  # noqa: N802
                if self.path != "/proxy-api":
                    self._send(404, b"{}", "application/json")
                    return
                length = int(self.headers.get("Content-Length") or "0")
                req_obj = json.loads(self.rfile.read(length).decode("utf-8"))
                method = str(req_obj.get("method") or "GET").upper()
                api_path = str(req_obj.get("path") or "/")
                if not api_path.startswith("/api/"):
                    self._send(400, b'{"status":400,"body":{"ok":false,"error":"Invalid path"}}', "application/json")
                    return
                body = req_obj.get("body") if method == "POST" else None
                code, reply = http_json(
                    upstream + api_path,
                    method=method,
                    body=body,
                    headers={"X-Bomcad-Role": "engineer", "X-Bomcad-Actor": "paired-qa-engineer"},
                )
                envelope = json.dumps({"status": code, "body": reply}).encode("utf-8")
                self._send(200, envelope, "application/json")

        self._httpd = http.server.ThreadingHTTPServer(("127.0.0.1", self.port), Handler)
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        if self._httpd:
            self._httpd.shutdown()
            self._httpd.server_close()
            self._httpd = None


# ============================================================================
# Capture Suites (Strictly Sequential)
# ============================================================================


def run_engineering_web_captures(
    *,
    pump_dir: Path,
    server_bin: Path,
    bomcad_bin: Path,
    revisions_bin: Path,
    chrome_bin: Path,
    out_dir: Path,
    run_desktop: bool,
    run_phone: bool,
    no_slicer: bool,
) -> list[CaptureRecord]:
    records: list[CaptureRecord] = []
    with ManagedBomcadServer(server_bin, pump_dir, default_role="engineer") as srv:
        seed_pump_revision_if_empty(
            srv.base_url,
            pump_dir,
            bomcad_bin=bomcad_bin,
            revisions_bin=revisions_bin,
            no_slicer=no_slicer,
        )
        with ChromeCdpSession(chrome_bin) as cdp:
            if run_desktop:
                d_out = out_dir / "web-desktop"
                cdp.set_viewport(1440, 900, scale=1.0, mobile=False)
                _configure_web_erp_prefs(
                    cdp, srv.base_url, theme="light", density="comfortable", role="engineer"
                )
                viewer_ready = (
                    "document.querySelector('bomcad-viewer') && "
                    "!document.querySelector('bomcad-viewer').hasAttribute('data-loading')"
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-parts-3d-assembly",
                        out_file=d_out / "eng-parts-3d-assembly.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0001",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=viewer_ready,
                        assert_viewer_frame=True,
                        assert_single_fit=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-parts-3d-bracket",
                        out_file=d_out / "eng-parts-3d-bracket.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=viewer_ready,
                        assert_viewer_frame=True,
                        assert_single_fit=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-parts-print-bracket",
                        out_file=d_out / "eng-parts-print-bracket.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003&mode=print",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('.eng-layer svg'))",
                        assert_single_fit=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-parts-fit-bracket",
                        out_file=d_out / "eng-parts-fit-bracket.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003&mode=fit",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js="(document.querySelector('.eng-gap')?.textContent || '').includes('0.20 mm')",
                        assert_viewer_frame=True,
                        assert_single_fit=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-revisions-drawer",
                        out_file=d_out / "eng-revisions-drawer.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003&mode=fit",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('[data-revisions]'))",
                        extra_action_js="document.querySelector('[data-revisions]')?.click()",
                        post_wait_js="Boolean(document.querySelector('#inspector-drawer .rev-card'))",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-revisions-proposal-approve",
                        out_file=d_out / "eng-revisions-proposal-approve.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003&mode=fit",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('[data-revisions]'))",
                        extra_action_js="""
                        (async () => {
                          document.querySelector('[data-revisions]')?.click();
                          for (let i = 0; i < 40; i++) {
                            const btn = document.querySelector('#inspector-drawer .rev-card [data-rev-action="approve"]');
                            if (btn) {
                              btn.click();
                              await new Promise((r) => setTimeout(r, 180));
                              const target = document.querySelector('#inspector-drawer .rev-proposal')
                                || document.querySelector('#inspector-drawer .rev-card');
                              target?.scrollIntoView({ block: 'start' });
                              break;
                            }
                            await new Promise((r) => setTimeout(r, 150));
                          }
                        })()
                        """,
                        post_wait_js="Boolean(document.querySelector('#inspector-drawer .rev-panel-approve'))",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-materials-qty1",
                        out_file=d_out / "eng-materials-qty1.png",
                        url=f"{srv.base_url}/#engineering/materials?part=PM-0001",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js="(document.querySelector('#materials-facts')?.textContent || '').includes('52.62')",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-materials-qty2",
                        out_file=d_out / "eng-materials-qty2.png",
                        url=f"{srv.base_url}/#engineering/materials?part=PM-0001",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('#materials-more'))",
                        extra_action_js="document.querySelector('#materials-more')?.click(); document.querySelector('#materials-stock')?.click();",
                        post_wait_js="document.querySelector('#materials-quantity')?.value === '2'",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-checks",
                        out_file=d_out / "eng-checks.png",
                        url=f"{srv.base_url}/#engineering/checks",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('.eng-host') && document.querySelector('.eng-host').textContent.trim().length > 40)",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-changes",
                        out_file=d_out / "eng-changes.png",
                        url=f"{srv.base_url}/#engineering/changes",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('.eng-host') && document.querySelector('.eng-host').textContent.trim().length > 30)",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="eng-guides",
                        out_file=d_out / "eng-guides.png",
                        url=f"{srv.base_url}/#engineering/guides",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('.eng-host') && document.querySelector('.eng-host').textContent.trim().length > 20)",
                    )
                )

            if run_phone:
                p_out = out_dir / "web-phone"
                cdp.set_viewport(390, 844, scale=2.0, mobile=True)
                _configure_web_erp_prefs(
                    cdp, srv.base_url, theme="light", density="comfortable", role="engineer"
                )
                viewer_ready = (
                    "document.querySelector('bomcad-viewer') && "
                    "!document.querySelector('bomcad-viewer').hasAttribute('data-loading')"
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-phone",
                        name="phone-eng-parts-3d",
                        out_file=p_out / "phone-eng-parts-3d.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js=viewer_ready,
                        assert_viewer_frame=True,
                        assert_single_fit=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-phone",
                        name="phone-eng-parts-fit",
                        out_file=p_out / "phone-eng-parts-fit.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003&mode=fit",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js="(document.querySelector('.eng-gap')?.textContent || '').includes('0.20 mm')",
                        assert_viewer_frame=True,
                        assert_single_fit=True,
                        assert_phone_fit_fold=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-phone",
                        name="phone-eng-parts-print",
                        out_file=p_out / "phone-eng-parts-print.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003&mode=print",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('.eng-layer svg'))",
                        assert_single_fit=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-phone",
                        name="phone-eng-revisions",
                        out_file=p_out / "phone-eng-revisions.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003&mode=fit",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('[data-revisions]'))",
                        extra_action_js="document.querySelector('[data-revisions]')?.click()",
                        post_wait_js="Boolean(document.querySelector('#inspector-drawer .rev-card'))",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-phone",
                        name="phone-eng-materials",
                        out_file=p_out / "phone-eng-materials.png",
                        url=f"{srv.base_url}/#engineering/materials?part=PM-0001",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js="Boolean(document.querySelector('#materials-results table'))",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-phone",
                        name="phone-area-drawer",
                        out_file=p_out / "phone-area-drawer.png",
                        url=f"{srv.base_url}/#engineering/parts?part=PM-0003",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js=viewer_ready,
                        extra_action_js="document.querySelector('#area-menu')?.setAttribute('open', '')",
                        post_wait_js="document.querySelector('#area-menu')?.hasAttribute('open')",
                    )
                )
    return records


def run_operations_and_books_captures(
    *,
    ops_dir: Path,
    server_bin: Path,
    chrome_bin: Path,
    out_dir: Path,
    run_desktop: bool,
    run_phone: bool,
) -> list[CaptureRecord]:
    records: list[CaptureRecord] = []
    with ManagedBomcadServer(server_bin, ops_dir, default_role="admin") as srv:
        seed_synthetic_books_vault(srv.base_url)

        with ChromeCdpSession(chrome_bin) as cdp:
            stage_loaded = (
                "document.querySelector('#main-stage') && "
                "!document.querySelector('#main-stage .loading-shell') && "
                "!document.querySelector('#main-stage .spinner')"
            )

            if run_desktop:
                d_out = out_dir / "web-desktop"
                cdp.set_viewport(1440, 900, scale=1.0, mobile=False)

                # 2x2 Light/Dark x Comfortable/Dense matrix on Operations Overview.
                for theme in ("light", "dark"):
                    for density in ("comfortable", "dense"):
                        _configure_web_erp_prefs(
                            cdp, srv.base_url, theme=theme, density=density, role="admin"
                        )
                        records.append(
                            _capture_page(
                                cdp,
                                suite="web-desktop",
                                name=f"ops-overview-{theme}-{density}",
                                out_file=d_out / f"ops-overview-{theme}-{density}.png",
                                url=f"{srv.base_url}/#overview",
                                width=1440,
                                height=900,
                                scale=1.0,
                                theme=theme,
                                density=density,
                                wait_js=stage_loaded,
                            )
                        )

                _configure_web_erp_prefs(
                    cdp, srv.base_url, theme="light", density="comfortable", role="admin"
                )
                for route in (
                    "copilots",
                    "configurator",
                    "eto-ecm",
                    "mrp",
                    "ledger",
                    "mes",
                    "wms-pm",
                    "sap-atp",
                    "field",
                    "finance",
                    "compliance",
                ):
                    records.append(
                        _capture_page(
                            cdp,
                            suite="web-desktop",
                            name=f"ops-{route}",
                            out_file=d_out / f"ops-{route}.png",
                            url=f"{srv.base_url}/#{route}",
                            width=1440,
                            height=900,
                            scale=1.0,
                            theme="light",
                            density="comfortable",
                            wait_js=stage_loaded,
                        )
                    )

                # ⌘K Command Palette capture.
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="ops-palette",
                        out_file=d_out / "ops-palette.png",
                        url=f"{srv.base_url}/#overview",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=stage_loaded,
                        extra_action_js="document.querySelector('#palette-trigger')?.click()",
                        post_wait_js="Boolean(document.querySelector('#command-palette') && !document.querySelector('#command-palette').hidden)",
                    )
                )

                # Part 360° drawer capture from Inventory / Ledger if a part link is present.
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-desktop",
                        name="ops-part360-drawer",
                        out_file=d_out / "ops-part360-drawer.png",
                        url=f"{srv.base_url}/#ledger",
                        width=1440,
                        height=900,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=stage_loaded,
                        extra_action_js="document.querySelector('[data-part-360]')?.click()",
                        post_wait_js="Boolean(document.querySelector('#inspector-drawer .part360-root') && !document.querySelector('#inspector-drawer .spinner'))",
                    )
                )

                # Books: 5 sections + Light & Dark Review + single-vault no-chevron check.
                for theme in ("light", "dark"):
                    _configure_web_erp_prefs(
                        cdp, srv.base_url, theme=theme, density="comfortable", role="admin"
                    )
                    records.append(
                        _capture_page(
                            cdp,
                            suite="web-desktop",
                            name=f"books-review-{theme}",
                            out_file=d_out / f"books-review-{theme}.png",
                            url=f"{srv.base_url}/#books/review",
                            width=1440,
                            height=900,
                            scale=1.0,
                            theme=theme,
                            density="comfortable",
                            wait_js="Boolean(document.querySelector('#books-rail .nav-item') && !document.querySelector('#main-stage .loading-shell'))",
                            assert_books_no_chevron=True,
                        )
                    )

                _configure_web_erp_prefs(
                    cdp, srv.base_url, theme="light", density="comfortable", role="admin"
                )
                for section in ("money_out", "money_in", "banking", "builds_close"):
                    records.append(
                        _capture_page(
                            cdp,
                            suite="web-desktop",
                            name=f"books-{section.replace('_', '-')}",
                            out_file=d_out / f"books-{section.replace('_', '-')}.png",
                            url=f"{srv.base_url}/#books/{section}",
                            width=1440,
                            height=900,
                            scale=1.0,
                            theme="light",
                            density="comfortable",
                            wait_js=stage_loaded,
                            assert_books_no_chevron=True,
                        )
                    )

            if run_phone:
                p_out = out_dir / "web-phone"
                cdp.set_viewport(390, 844, scale=2.0, mobile=True)
                for theme in ("light", "dark"):
                    _configure_web_erp_prefs(
                        cdp, srv.base_url, theme=theme, density="comfortable", role="admin"
                    )
                    records.append(
                        _capture_page(
                            cdp,
                            suite="web-phone",
                            name=f"phone-ops-overview-{theme}",
                            out_file=p_out / f"phone-ops-overview-{theme}.png",
                            url=f"{srv.base_url}/#overview",
                            width=390,
                            height=844,
                            scale=2.0,
                            theme=theme,
                            density="comfortable",
                            wait_js=stage_loaded,
                        )
                    )
                _configure_web_erp_prefs(
                    cdp, srv.base_url, theme="light", density="comfortable", role="admin"
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-phone",
                        name="phone-ops-mes",
                        out_file=p_out / "phone-ops-mes.png",
                        url=f"{srv.base_url}/#mes",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js=stage_loaded,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="web-phone",
                        name="phone-books-review",
                        out_file=p_out / "phone-books-review.png",
                        url=f"{srv.base_url}/#books/review",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js=stage_loaded,
                    )
                )
    return records


def run_remote_pwa_captures(
    *,
    pump_dir: Path,
    server_bin: Path,
    bomcad_bin: Path,
    revisions_bin: Path,
    chrome_bin: Path,
    out_dir: Path,
    no_slicer: bool,
) -> list[CaptureRecord]:
    records: list[CaptureRecord] = []
    if not (WEB_REMOTE_DIST_DIR / "remote.js").is_file():
        raise FileNotFoundError(
            f"Built Paired Remote bundle not found at {WEB_REMOTE_DIST_DIR / 'remote.js'}; "
            "run `node web/remote/build.mjs` first."
        )

    r_out = out_dir / "remote"
    with (
        tempfile.TemporaryDirectory(prefix="bomcad-remote-cache-") as cache_str,
        ManagedBomcadServer(server_bin, pump_dir, default_role="engineer") as srv,
    ):
        seed_pump_revision_if_empty(
            srv.base_url,
            pump_dir,
            bomcad_bin=bomcad_bin,
            revisions_bin=revisions_bin,
            no_slicer=no_slicer,
        )
        snapshot = _collect_pump_remote_snapshot(
            pump_dir, bomcad_bin, srv.base_url, Path(cache_str)
        )

        with ManagedRemoteHarnessServer(pump_dir, srv.base_url, snapshot) as harness:
            with ChromeCdpSession(chrome_bin) as cdp:
                # Desktop Paired Remote (1280x800 @1x).
                cdp.set_viewport(1280, 800, scale=1.0, mobile=False)
                cdp.set_color_scheme("light")
                ready_js = "window.__bomcadRemoteReady === true"

                select_bracket_js = """
                (() => {
                  const cards = Array.from(document.querySelectorAll('.bc-part-card'));
                  const target = cards.find((c) => (c.querySelector('.bc-part-id')?.textContent || '').trim() === 'PM-0003') || cards[0];
                  target?.click();
                })()
                """
                select_bracket_then_fit_js = """
                (async () => {
                  const cards = Array.from(document.querySelectorAll('.bc-part-card'));
                  const target = cards.find((c) => (c.querySelector('.bc-part-id')?.textContent || '').trim() === 'PM-0003') || cards[0];
                  target?.click();
                  await new Promise((r) => setTimeout(r, 250));
                  document.querySelector('[data-mode="fit"]')?.click();
                })()
                """
                open_revisions_js = """
                (async () => {
                  const cards = Array.from(document.querySelectorAll('.bc-part-card'));
                  const target = cards.find((c) => (c.querySelector('.bc-part-id')?.textContent || '').trim() === 'PM-0003') || cards[0];
                  target?.click();
                  await new Promise((r) => setTimeout(r, 350));
                  let revBtn = document.querySelector('[data-action="open-revisions"]');
                  if (!revBtn) {
                    document.querySelector('[aria-label*="Inspector"], .bc-inspector-toggle')?.click();
                    await new Promise((r) => setTimeout(r, 250));
                    revBtn = document.querySelector('[data-action="open-revisions"]');
                  }
                  revBtn?.click();
                })()
                """

                records.append(
                    _capture_page(
                        cdp,
                        suite="remote",
                        name="remote-desktop-parts",
                        out_file=r_out / "remote-desktop-parts.png",
                        url=f"{harness.base_url}/qa-remote.html?theme=light&grant=revisions",
                        width=1280,
                        height=800,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=f"{ready_js} && Array.from(document.querySelectorAll('.bc-part-card img')).slice(0, 4).every(i => i.complete && i.naturalWidth > 0)",
                        assert_remote_no_chevron=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="remote",
                        name="remote-desktop-3d-frame",
                        out_file=r_out / "remote-desktop-3d-frame.png",
                        url=f"{harness.base_url}/qa-remote.html?theme=light&grant=revisions",
                        width=1280,
                        height=800,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=ready_js,
                        extra_action_js=select_bracket_js,
                        post_wait_js="Boolean(document.querySelector('bomcad-viewer') && !document.querySelector('bomcad-viewer').hasAttribute('data-loading'))",
                        assert_viewer_frame=True,
                        assert_remote_no_chevron=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="remote",
                        name="remote-desktop-fit",
                        out_file=r_out / "remote-desktop-fit.png",
                        url=f"{harness.base_url}/qa-remote.html?theme=light&grant=revisions",
                        width=1280,
                        height=800,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=ready_js,
                        extra_action_js=select_bracket_then_fit_js,
                        post_wait_js="Boolean(document.querySelector('[data-mode=\"fit\"][aria-selected=\"true\"]')) && (document.body.innerText || '').includes('0.20')",
                        assert_remote_no_chevron=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="remote",
                        name="remote-desktop-revisions",
                        out_file=r_out / "remote-desktop-revisions.png",
                        url=f"{harness.base_url}/qa-remote.html?theme=light&grant=revisions",
                        width=1280,
                        height=800,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=ready_js,
                        extra_action_js=open_revisions_js,
                        post_wait_js="Boolean(document.querySelector('iframe.bc-paired-work'))",
                        settle_seconds=1.2,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="remote",
                        name="remote-desktop-checks",
                        out_file=r_out / "remote-desktop-checks.png",
                        url=f"{harness.base_url}/qa-remote.html?theme=light&grant=revisions",
                        width=1280,
                        height=800,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=ready_js,
                        extra_action_js="document.querySelector('[data-destination=\"check\"]')?.click()",
                        post_wait_js="Boolean(document.querySelector('[data-destination=\"check\"].is-active'))",
                        assert_remote_no_chevron=True,
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="remote",
                        name="remote-desktop-materials",
                        out_file=r_out / "remote-desktop-materials.png",
                        url=f"{harness.base_url}/qa-remote.html?theme=light&grant=revisions",
                        width=1280,
                        height=800,
                        scale=1.0,
                        theme="light",
                        density="comfortable",
                        wait_js=ready_js,
                        extra_action_js="document.querySelector('[data-destination=\"build\"]')?.click()",
                        post_wait_js="Boolean(document.querySelector('[data-destination=\"build\"].is-active'))",
                        assert_remote_no_chevron=True,
                    )
                )

                # Phone Paired Remote (390x844 @2x).
                cdp.set_viewport(390, 844, scale=2.0, mobile=True)
                records.append(
                    _capture_page(
                        cdp,
                        suite="remote",
                        name="remote-phone-parts",
                        out_file=r_out / "remote-phone-parts.png",
                        url=f"{harness.base_url}/qa-remote.html?theme=light&grant=revisions",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js=f"{ready_js} && Array.from(document.querySelectorAll('.bc-part-card img')).slice(0, 4).every(i => i.complete && i.naturalWidth > 0)",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="remote",
                        name="remote-phone-fit",
                        out_file=r_out / "remote-phone-fit.png",
                        url=f"{harness.base_url}/qa-remote.html?theme=light&grant=revisions",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js=ready_js,
                        extra_action_js=select_bracket_then_fit_js,
                        post_wait_js="Boolean(document.querySelector('[data-mode=\"fit\"][aria-selected=\"true\"]')) && (document.body.innerText || '').includes('0.20')",
                    )
                )
                records.append(
                    _capture_page(
                        cdp,
                        suite="remote",
                        name="remote-phone-checks",
                        out_file=r_out / "remote-phone-checks.png",
                        url=f"{harness.base_url}/qa-remote.html?theme=light&grant=revisions",
                        width=390,
                        height=844,
                        scale=2.0,
                        theme="light",
                        density="comfortable",
                        wait_js=ready_js,
                        extra_action_js="document.querySelector('[data-destination=\"check\"]')?.click()",
                        post_wait_js="Boolean(document.querySelector('[data-destination=\"check\"].is-active'))",
                    )
                )
    return records


# ============================================================================
# Visual-Proof Sheet & 1:1 Loupe Crop Generation
# ============================================================================


def run_visual_proof_suite(out_dir: Path, suites: set[str]) -> dict[str, Any]:
    vp_bin = shutil.which("visual-proof")
    if not vp_bin:
        return {"ran": False, "reason": "visual-proof not found on PATH"}

    sheets: dict[str, str] = {}
    crops: dict[str, str] = {}
    env = sanitized_env()

    for suite in ("web-desktop", "web-phone", "remote"):
        if suite not in suites:
            continue
        pngs = sorted((out_dir / suite).glob("*.png"))
        if not pngs:
            continue
        sheet_dir = out_dir / f"proof-{suite}"
        cmd = [vp_bin, "sheet", *[str(p) for p in pngs], "-o", str(sheet_dir)]
        proc = subprocess.run(cmd, env=env, capture_output=True, text=True, check=False)
        if proc.returncode == 0:
            sheets[suite] = str(sheet_dir)
        else:
            sheets[suite] = f"ERROR ({proc.returncode}): {(proc.stderr or proc.stdout).strip()[:200]}"

    crop_dir = out_dir / "proof-crops"
    crop_dir.mkdir(parents=True, exist_ok=True)
    crop_specs = [
        (
            "desktop-rail",
            out_dir / "web-desktop" / "ops-overview-light-dense.png",
            ["rail:0,0,340,540", "dense-table:320,160,960,520"],
        ),
        (
            "phone-fit-fold",
            out_dir / "web-phone" / "phone-eng-parts-fit.png",
            ["header-stage:0,0,780,840", "clearance-fold:0,760,780,920"],
        ),
    ]
    for label, img_path, rois in crop_specs:
        if not img_path.is_file():
            continue
        dest = crop_dir / f"{label}.png"
        cmd = [vp_bin, "crops", str(img_path), "-o", str(dest)]
        for roi in rois:
            cmd.extend(["--roi", roi])
        proc = subprocess.run(cmd, env=env, capture_output=True, text=True, check=False)
        if proc.returncode == 0:
            crops[label] = str(dest)

    return {"ran": True, "sheets": sheets, "crops": crops}


# ============================================================================
# Main CLI Entry Point
# ============================================================================


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Sequential, privacy-enforced visual QA capture runner for Bomcad "
            "(Web Desktop 1440x900, Web Phone 390x844 @2x, Paired Remote PWA 1280x800 & 390x844)."
        )
    )
    parser.add_argument(
        "--out",
        required=True,
        help="Output directory for screenshots, visual-proof sheets, and qa-report.json (must be outside repo root).",
    )
    parser.add_argument(
        "--suites",
        default="web-desktop,web-phone,remote",
        help="Comma-separated suites to capture (default: web-desktop,web-phone,remote).",
    )
    parser.add_argument(
        "--pump-workspace",
        default=None,
        help="Optional pre-populated temp copy of examples/pump-mount (never mutates examples/pump-mount/).",
    )
    parser.add_argument(
        "--ops-workspace",
        default=None,
        help="Optional pre-populated synthetic VoltTrack FY2026 workspace (never uses HSM).",
    )
    parser.add_argument(
        "--chrome",
        default=str(DEFAULT_CHROME_BIN),
        help=f"Path to Google Chrome executable (default: {DEFAULT_CHROME_BIN}).",
    )
    parser.add_argument("--bomcad-server", default=None, help="Explicit path to bomcad-server binary.")
    parser.add_argument("--bomcad-bin", default=None, help="Explicit path to bomcad CLI binary.")
    parser.add_argument("--bomcad-revisions-bin", default=None, help="Explicit path to bomcad-revisions CLI binary.")
    parser.add_argument("--volttrack-sim", default=None, help="Explicit path to volttrack-sim binary.")
    parser.add_argument(
        "--no-slicer",
        action="store_true",
        help="Pass --no-slicer when auto-seeding the Pump Bracket 4 mm -> 6 mm proposal.",
    )
    parser.add_argument(
        "--skip-visual-proof",
        action="store_true",
        help="Skip invoking visual-proof sheet/crops after PNG captures.",
    )
    parser.add_argument(
        "--allow-in-repo-out",
        action="store_true",
        help="Override the safety guard forbidding --out inside the repository tree.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    out_dir = Path(args.out).resolve()
    if not args.allow_in_repo_out and (out_dir == REPO_ROOT or out_dir.is_relative_to(REPO_ROOT)):
        print(
            f"error: refusing to write QA artifacts inside repository tree ({out_dir}). "
            "Pass a temp path like --out /tmp/bomcad-qa-matrix.",
            file=sys.stderr,
        )
        return 2

    suites = {s.strip().lower() for s in args.suites.split(",") if s.strip()}
    valid_suites = {"web-desktop", "web-phone", "remote"}
    unknown = suites - valid_suites
    if unknown or not suites:
        print(f"error: invalid --suites {sorted(unknown)}; expected subset of {sorted(valid_suites)}", file=sys.stderr)
        return 2

    chrome_bin = Path(args.chrome)
    if not chrome_bin.is_file() or not os.access(chrome_bin, os.X_OK):
        print(f"error: Google Chrome executable not found at {chrome_bin}", file=sys.stderr)
        return 2

    try:
        server_bin = find_repo_binary("bomcad-server", args.bomcad_server)
        bomcad_bin = find_repo_binary("bomcad", args.bomcad_bin)
        revisions_bin = find_repo_binary("bomcad-revisions", args.bomcad_revisions_bin)
    except FileNotFoundError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    out_dir.mkdir(parents=True, exist_ok=True)
    records: list[CaptureRecord] = []

    with tempfile.TemporaryDirectory(prefix="bomcad-qa-fixtures-") as tmp_str:
        tmp_root = Path(tmp_str).resolve()

        # 1. Prepare isolated Pump Mount workspace (never touches examples/pump-mount/).
        if args.pump_workspace:
            pump_dir = Path(args.pump_workspace).resolve()
            if pump_dir == PUMP_MOUNT_SAMPLE.resolve():
                print(
                    "error: refusing to run QA captures directly against examples/pump-mount/. "
                    "Omit --pump-workspace to auto-copy into a temp folder.",
                    file=sys.stderr,
                )
                return 2
        else:
            pump_dir = copy_clean_pump_mount(tmp_root / "pump-mount")

        # 2. Prepare clean synthetic Operations workspace (VoltTrack FY2026; never HSM).
        if args.ops_workspace:
            ops_dir = Path(args.ops_workspace).resolve()
        else:
            ops_dir = tmp_root / "volttrack-fy2026"
            try:
                sim_bin = find_repo_binary("volttrack-sim", args.volttrack_sim)
            except FileNotFoundError:
                sim_bin = None
            if sim_bin:
                proc = subprocess.run(
                    [str(sim_bin), "--out", str(ops_dir), "--fiscal-year", "2026"],
                    env=sanitized_env(),
                    capture_output=True,
                    text=True,
                    check=False,
                )
                if proc.returncode != 0:
                    raise RuntimeError(
                        f"volttrack-sim failed ({proc.returncode}): {proc.stderr or proc.stdout}"
                    )
            else:
                ops_dir.mkdir(parents=True, exist_ok=True)

        run_desktop = "web-desktop" in suites
        run_phone = "web-phone" in suites

        # Phase A: Web Engineering (Desktop + Phone) sequentially.
        if run_desktop or run_phone:
            records.extend(
                run_engineering_web_captures(
                    pump_dir=pump_dir,
                    server_bin=server_bin,
                    bomcad_bin=bomcad_bin,
                    revisions_bin=revisions_bin,
                    chrome_bin=chrome_bin,
                    out_dir=out_dir,
                    run_desktop=run_desktop,
                    run_phone=run_phone,
                    no_slicer=args.no_slicer,
                )
            )

        # Phase B: Web Operations + Books (Desktop + Phone) sequentially.
        if run_desktop or run_phone:
            records.extend(
                run_operations_and_books_captures(
                    ops_dir=ops_dir,
                    server_bin=server_bin,
                    chrome_bin=chrome_bin,
                    out_dir=out_dir,
                    run_desktop=run_desktop,
                    run_phone=run_phone,
                )
            )

        # Phase C: Paired Remote PWA (Desktop 1280x800 + Phone 390x844 @2x) sequentially.
        if "remote" in suites:
            records.extend(
                run_remote_pwa_captures(
                    pump_dir=pump_dir,
                    server_bin=server_bin,
                    bomcad_bin=bomcad_bin,
                    revisions_bin=revisions_bin,
                    chrome_bin=chrome_bin,
                    out_dir=out_dir,
                    no_slicer=args.no_slicer,
                )
            )

    proof_info = (
        {"ran": False, "reason": "skipped via --skip-visual-proof"}
        if args.skip_visual_proof
        else run_visual_proof_suite(out_dir, suites)
    )

    failures = [asdict(r) for r in records if not r.ok]
    report = {
        "ok": len(failures) == 0,
        "out_dir": str(out_dir),
        "suites": sorted(suites),
        "hsm_env_unset": True,
        "total_captures": len(records),
        "passed": sum(1 for r in records if r.ok),
        "failed": len(failures),
        "visual_proof": proof_info,
        "captures": [asdict(r) for r in records],
    }
    report_path = out_dir / "qa-report.json"
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(
        json.dumps(
            {
                "ok": report["ok"],
                "report": str(report_path),
                "total_captures": report["total_captures"],
                "passed": report["passed"],
                "failed": report["failed"],
                "visual_proof": proof_info,
            },
            indent=2,
        )
    )
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
