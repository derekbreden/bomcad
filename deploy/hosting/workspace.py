#!/usr/bin/env python3
"""Run a private Bomcad server. All paths are relative to its service directory."""

import argparse
import hashlib
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path


def starting_points():
    path = Path(__file__).with_name("starts.json")
    if not path.exists():
        path = Path(__file__).resolve().parents[2] / "web/app/src/lib/starts.json"
    return {entry["id"]: entry for entry in json.loads(path.read_text())}


STARTS = starting_points()


def start_name(key):
    task = STARTS[key]
    return task["studio"] if key == task["studio"].lower() else task["label"]


def start_query(key):
    studio = STARTS[key]["studio"].lower()
    return "?studio=" + studio + ("&start=" + key if key != studio else "")


def server_env():
    domain = os.environ["BOMCAD_DOMAIN"]
    if not re.fullmatch(r"[a-z0-9][a-z0-9.-]*[a-z0-9]", domain):
        raise ValueError("Expected the company's DNS name")
    return {
        "PATH": os.environ["PATH"], "HOME": os.environ["HOME"],
        "BOMCAD_HOSTED_OWNER": os.environ["BOMCAD_HOSTED_OWNER"],
        "BOMCAD_DOMAIN": domain, "BOMCAD_AUTH_MODE": "multi_user",
        "BOMCAD_SECURE_COOKIES": "true", "BOMCAD_CORS_ORIGINS": "https://" + domain,
    }


def run(program, *args, **kwargs):
    return subprocess.check_output([program, *args], text=True, **kwargs).strip()


def hosted(directory, *args):
    return run(directory / "app/bomcad", "hosted", "--workspace", directory / "data", *args,
               env=server_env())


def invitation(directory, email, studio=None):
    if studio:
        if studio not in STARTS:
            raise ValueError("Choose a Bomcad studio")
        if email.casefold() != os.environ["BOMCAD_HOSTED_OWNER"].casefold():
            raise ValueError("Use the registered owner for the first workspace")
    link = hosted(directory, "--invite", email)
    if not studio:
        return link
    home = "https://" + os.environ["BOMCAD_DOMAIN"] + "/"
    if not link.startswith(home + "#access="):
        raise ValueError("Check the company address before inviting its owner")
    return home + start_query(studio) + link[len(home):]


def inventory(data):
    root = data / ".bomcad"
    if not (root / ".vault_master.key").is_file() or not (root / "auth.sqlite").is_file():
        raise ValueError("The account database or key is missing")
    result = {"key": hashlib.sha256((root / ".vault_master.key").read_bytes()).hexdigest()}
    for path in [root / "auth.sqlite", *sorted(root.glob("tenants/*/workspace.sqlite"))]:
        db = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)
        try:
            if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
                raise ValueError(f"Cannot verify {path.name}")
            queries = (["SELECT user_id,email,is_active FROM users ORDER BY user_id",
                        "SELECT * FROM memberships ORDER BY tenant_slug,user_id"]
                       if path.name == "auth.sqlite" else ["SELECT * FROM events ORDER BY seq"])
            rows = []
            for query in queries:
                digest = hashlib.sha256()
                count = 0
                for count, row in enumerate(db.execute(query), 1):
                    digest.update(json.dumps(row, default=bytes.hex).encode())
                rows.extend([count, digest.hexdigest()])
            result[str(path.relative_to(root))] = rows
        finally:
            db.close()
    return result


def snapshot(data):
    inventory(data)
    result = run("restic", "backup", "--json", "--exclude", ".recovery", "--tag", "company",
                 ".", cwd=data)
    summary = json.loads(result.splitlines()[-1])
    snapshot_id = summary["snapshot_id"]
    if not re.fullmatch("[0-9a-f]{64}", snapshot_id):
        raise ValueError("No confirmed backup")
    return snapshot_id


def restore(snapshot_id, target):
    if not re.fullmatch("[0-9a-f]{64}", snapshot_id) or target.exists():
        raise ValueError("Restore a specific backup into an empty location")
    with tempfile.TemporaryDirectory(dir=target.parent) as scratch:
        run("restic", "restore", snapshot_id, "--target", scratch, "--verify")
        roots = list(Path(scratch).rglob(".bomcad/auth.sqlite"))
        if len(roots) != 1:
            raise ValueError("Expected one workspace in this backup")
        data = roots[0].parent.parent
        inventory(data)
        # Restic may restore relative to the selected directory itself.
        target.mkdir(mode=0o700)
        for child in data.iterdir():
            child.rename(target / child.name)


def server_args(directory, port):
    return [str(directory / "app/bomcad"), "serve", "--workspace", str(directory / "data"),
            "--host", "127.0.0.1", "--port", str(port)]


def preview(directory, expected):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    child = subprocess.Popen(server_args(directory, port), env=server_env(), cwd=directory)
    try:
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline and child.poll() is None:
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/status", timeout=3) as response:
                    status = json.load(response)["data"]
            except OSError:
                time.sleep(.2)
                continue
            if status.get("hosted") and status["version"] == expected and status["status"] == "ok":
                return
            raise ValueError("Wrong release or hosting mode")
        raise RuntimeError("The new server failed to start")
    finally:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def activate(root, package, version, recovery=None):
    """Only change the live pointer after restoring and exercising an isolated candidate."""
    current = root / "current"
    if recovery and current.exists():
        raise ValueError("Disaster recovery needs a fresh service directory")
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Specify an exact release")
    expected = None
    if current.exists():
        expected = inventory(current / "data")
        recovery = snapshot((current / "data").resolve())
        print(f"Recovery copy {recovery}", flush=True)
    candidate = Path(tempfile.mkdtemp(prefix="release-" + version + "-", dir=root))
    try:
        shutil.copytree(package, candidate / "app")
        if recovery:
            restore(recovery, candidate / "data")
        else:
            (candidate / "data").mkdir()
        status = json.loads(hosted(candidate))
        if status["version"] != version:
            raise ValueError("The package version does not match the requested release")
        preview(candidate, version)
        after = inventory(candidate / "data")
        if expected is not None and after != expected:
            raise ValueError("The key, accounts, memberships or company events changed")
        next_link = root / (candidate.name + ".link")
        next_link.symlink_to(candidate.name)
        next_link.replace(current)
    except Exception:
        if current.resolve() != candidate:
            shutil.rmtree(candidate)
        raise
    print(f"Ready to start Bomcad {version}")


def main():
    import fcntl
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for action in ["activate", "recover"]:
        sub = commands.add_parser(action)
        sub.add_argument("version")
        sub.add_argument("package", type=Path)
        if action == "recover":
            sub.add_argument("snapshot")
    commands.add_parser("serve").add_argument("--port", type=int, default=3480)
    commands.add_parser("backup")
    commands.add_parser("status")
    invite = commands.add_parser("invite")
    invite.add_argument("email")
    invite.add_argument("--studio", choices=STARTS)
    args = parser.parse_args()
    root = Path.cwd()
    current = (root / "current").resolve()
    if args.command not in ("activate", "recover") and not (current / "app/bomcad").is_file():
        parser.error("Activate a release or restore the company first.")
    with (root / ".operations").open("a") as lock:
        shared = args.command in ("invite", "status", "serve")
        fcntl.flock(lock, (fcntl.LOCK_SH if shared else fcntl.LOCK_EX) | fcntl.LOCK_NB)
        if args.command == "serve":
            os.set_inheritable(lock.fileno(), True)
            cmd = server_args(current, args.port)
            os.execve(cmd[0], cmd, server_env())
        elif args.command == "invite":
            print(invitation(current, args.email, args.studio))
        elif args.command == "status":
            print(hosted(current))
        elif args.command == "backup":
            print(snapshot(current / "data"))
        else:
            activate(root, args.package.resolve(), args.version, getattr(args, "snapshot", None))


if __name__ == "__main__":
    main()
