#!/usr/bin/env python3
"""Exercise an upgrade, failed promotion, account recovery and departure using sample data."""
import argparse
import contextlib
from decimal import Decimal
import json
import os
from pathlib import Path
import secrets
import socket
import sqlite3
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import workspace

OWNER = "owner@example.org"
REP = "sales@example.org"
PASSWORD = secrets.token_urlsafe(24)
COMPANY = "/tenants/midwest"


class Client:
    def __init__(self, port):
        self.base = f"http://127.0.0.1:{port}/api"
        self.cookie = ""

    def request(self, route, body=None, *, reject=False):
        binary = isinstance(body, bytes)
        headers = {"Content-Type": "application/gzip" if binary else "application/json"}
        if self.cookie:
            headers["Cookie"] = self.cookie
        if body is not None and not binary:
            body = json.dumps(body).encode()
        try:
            with urlopen(Request(self.base + route, body, headers), timeout=45) as response:
                if reject:
                    raise AssertionError(f"{route} should have been refused")
                cookie = response.headers.get("Set-Cookie")
                if cookie:
                    self.cookie = cookie.split(";")[0]
                return response.read() if route.endswith("/backup") else json.load(response)["data"]
        except HTTPError as exc:
            if reject and exc.code in (400, 401, 403, 409, 422):
                return
            detail = exc.read().decode()[:320]
            raise AssertionError(f"{route}: {exc.code} {detail}") from None

    def login(self, email):
        self.request("/auth/login", dict(email=email, password=PASSWORD))
        return self.request("/auth/me")


@contextlib.contextmanager
def serve(binary, data, *, local=False):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    env = {"HOME": str(Path.home()), "PATH": os.environ["PATH"]} if local else workspace.server_env()
    if os.name == "nt":
        for key in ("SystemRoot", "TEMP", "TMP", "LOCALAPPDATA", "USERPROFILE", "APPDATA"):
            if key in os.environ:
                env[key] = os.environ[key]
    if local:
        env["BOMCAD_LOOPBACK_TOKEN"] = secrets.token_hex(32)
    child = subprocess.Popen([binary, "serve", "--workspace", data, "--port", str(port)],
                             env=env, cwd=data.parent, stderr=subprocess.DEVNULL)
    try:
        user = Client(port)
        for _ in range(200):
            if child.poll() is not None:
                raise RuntimeError("Test server stopped")
            try:
                status = user.request("/status")
                if status.get("hosted", False) != (not local):
                    raise RuntimeError("The test server started in the wrong hosting mode")
                break
            except OSError:
                time.sleep(.1)
        else:
            raise RuntimeError("Test server did not become ready")
        if local:
            user.request("/auth/loopback-exchange", {"token": env["BOMCAD_LOOPBACK_TOKEN"]})
        yield user, Client(port)
    finally:
        child.terminate()
        child.wait(timeout=10)


def registration(email, code=None):
    return dict(email=email, display_name="Sales" if email == REP else "Owner",
                password=PASSWORD, access_code=code)


def backlog(user):
    orders = user.request(COMPANY + "/master/sales-orders?company=MH01")
    customers = user.request(COMPANY + "/master/customers?company=MH01")
    readiness = user.request(COMPANY + "/sales/orders/readiness-summary?company=MH01")
    names = {entry["id"]: entry["data"]["name"] for entry in customers["items"]}
    amounts = {names[o["data"]["customer_id"]]: sum(
        Decimal(line["qty_ordered"]) * Decimal(line["unit_price"]) for line in o["data"]["lines"]
    ) for o in orders["items"]}
    assert amounts == {"Badger Fluid Power Distribution LLC": 2160, "Northstar Heavy Equipment Inc.": 17700}
    assert sum(amounts.values()) == 19860
    return {"sales-orders": orders, "customers": customers, "readiness-summary": readiness}


def add_blocked_order(user):
    source = user.request(COMPANY + "/master/sales-orders?company=MH01")["items"][0]["data"]
    user.request(COMPANY + "/master/sales-orders", {
        **source, "id": "SO-2026-0001", "customer_id": "C-BADGERFLUID",
        "customer_po": "BF-74216", "delivery_block": "Customer requested hold",
        "lines": [{**source["lines"][0], "qty_ordered": "4", "unit_price": "540.00"}],
    })


def seed_company(site, package):
    version = workspace.run(package / "bomcad", "--version").split()[-1]
    workspace.activate(site, package, version)
    current = site / "current"
    with serve(current / "app/bomcad", current / "data") as (owner, rep):
        owner.request("/auth/register", registration(OWNER), reject=True)
        link = workspace.invitation(current, OWNER, "orders")
        assert "/?studio=orders#access=" in link
        token = link.split("#access=")[1]
        owner.request("/auth/register", registration(OWNER, token))
        owner.request("/tenants/seed-sample", dict(slug="midwest", sample="enterprise_mfg"))
        add_blocked_order(owner)
        added = owner.request(COMPANY + "/members", dict(email=REP, display_name="Shari", role="sales"))
        rep.request("/auth/register", registration(REP, added["invitation"]))
        assert "midwest" in rep.login(REP)["tenants"]
        initial = backlog(rep)
        rep.request(COMPANY + "/backup", reject=True)
        print("Two accounts, a sales role and a restricted export verified.", flush=True)
        return initial


def exercise(root, package, previous):
    repository = root / "offsite"
    os.environ.update(BOMCAD_DOMAIN="test.example.org", BOMCAD_HOSTED_OWNER=OWNER,
                      RESTIC_PASSWORD=secrets.token_hex(24), RESTIC_REPOSITORY=str(repository),
                      RESTIC_CACHE_DIR=str(root / "cache"))
    workspace.run("restic", "init")
    site = root / "server"
    site.mkdir()
    current = site / "current"
    initial = seed_company(site, previous or package)
    version = workspace.run(package / "bomcad", "--version").split()[-1]
    activity = json.loads(workspace.hosted(current))
    assert activity["first_day"] and activity["last_day"]
    with contextlib.closing(sqlite3.connect(current / "data/.bomcad/auth.sqlite")) as db:
        db.execute("""UPDATE hosted_company SET first_day=date('now','-7 days'),
                      last_day=date('now','-1 day') WHERE id=1""")
        db.commit()
    history = json.loads(workspace.hosted(current))

    receipt = current / "data/.bomcad/tenants/midwest/attachments/rehearsal.txt"
    receipt.parent.mkdir(exist_ok=True)
    receipt.write_text("Sample receipt")
    original = current.resolve()
    original_inventory = workspace.inventory(current / "data")
    try:
        workspace.activate(site, package, "999.99.99")
    except ValueError as err:
        assert "package version" in str(err), str(err)
    else:
        raise AssertionError("Unexpected release was accepted")
    assert current.resolve() == original
    print("Failed promotion left the old company in place.", flush=True)
    workspace.activate(site, package, version)
    assert receipt.read_text() == "Sample receipt"
    assert workspace.inventory(current / "data") == original_inventory
    snapshot = workspace.snapshot((current / "data").resolve())
    rescue = root / "clean-machine"
    rescue.mkdir()
    workspace.activate(rescue, package, version, snapshot)
    restored = rescue / "current"
    assert workspace.inventory(restored / "data") == original_inventory
    earlier = json.loads(workspace.hosted(restored))
    assert earlier["first_day"] == history["first_day"] and earlier["last_day"] == history["last_day"]
    with serve(restored / "app/bomcad", restored / "data") as (owner, rep):
        owner.request("/status")
        assert json.loads(workspace.hosted(restored)) == earlier
        rep.request("/auth/register", registration("unknown@example.org"), reject=True)
        assert "midwest" in owner.login(OWNER)["tenants"]
        assert "midwest" in rep.login(REP)["tenants"]
        rep.request(COMPANY + "/backup", reject=True)
        owner.request("/tenants", {"slug": "second"}, reject=True)
        token = workspace.hosted(restored, "--invite", REP).split("#access=")[1]
        owner.request("/auth/register", registration(OWNER, token), reject=True)
        rep.request("/auth/register", registration(REP, token))
        rep.request("/auth/register", registration(REP, token), reject=True)
        opened = json.loads(workspace.hosted(restored))
        assert opened["first_day"] == earlier["first_day"] and opened["last_day"] > earlier["last_day"]
        print("Only a signed-in return advanced the last active day.")
        recovered = backlog(rep)
        assert initial["sales-orders"] == recovered["sales-orders"]
        print("Both customers and their $19,860 backlog survived the upgrade and restore.")
        backup = owner.request(COMPANY + "/backup")
    before = workspace.inventory(restored / "data")
    desktop = root / "desktop"
    with serve(package / "bomcad", desktop, local=True) as (user, _):
        user.request("/tenants", dict(slug="midwest", legal_name="Empty company"))
        local = workspace.inventory(desktop)
        user.request(COMPANY + "/backups/restore", backup)
        assert "midwest" in user.request("/auth/me")["tenants"]
        assert backlog(user)["sales-orders"] == recovered["sales-orders"]
    after = workspace.inventory(desktop)
    assert after["auth.sqlite"] == local["auth.sqlite"]
    assert after["key"] == local["key"] and after["key"] != before["key"]
    db = "tenants/midwest/workspace.sqlite"
    assert before[db] == after[db] and after[db][0] > 0
    assert (desktop / ".bomcad/tenants/midwest/attachments/rehearsal.txt").read_text() == "Sample receipt"
    print(f"Verified {after[db][0]} events and the attachment in the free app with its own accounts and key.")
    return recovered


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--previous", type=Path)
    parser.add_argument("--orders", type=Path, help="Write the restored sample print inputs")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        result = exercise(Path(directory).resolve(), args.package.resolve(), args.previous and args.previous.resolve())
        if args.orders:
            args.orders.write_text(json.dumps(result, indent=2))
