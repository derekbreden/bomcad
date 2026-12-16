"""Start an isolated Bomcad process and keep its sign-in in memory."""
import contextlib
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import workspace


class Client:
    def __init__(self, port):
        self.base = f"http://127.0.0.1:{port}/api"
        self.cookie = ""
        self.owner_url = None

    def request(self, route, body=None, *, reject=False, method=None):
        binary = isinstance(body, bytes)
        headers = {"Content-Type": "application/gzip" if binary else "application/json"}
        if self.cookie:
            headers["Cookie"] = self.cookie
        if body is not None and not binary:
            body = json.dumps(body).encode()
        try:
            with urlopen(Request(self.base + route, body, headers, method=method), timeout=45) as response:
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

    def login(self, email, password):
        self.request("/auth/login", dict(email=email, password=password))
        return self.request("/auth/me")


@contextlib.contextmanager
def serve(binary, data, *, local=False, web=None):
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
    command = [binary, "serve", "--workspace", data, "--port", str(port)]
    if web:
        command.extend(["--web-dir", str(web)])
    child = subprocess.Popen(command, env=env, cwd=data.parent,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        user = Client(port)
        for _ in range(200):
            if child.poll() is not None:
                raise RuntimeError("Local server stopped")
            try:
                status = user.request("/status")
                if status.get("hosted", False) != (not local):
                    raise RuntimeError("The server started in the wrong hosting mode")
                break
            except OSError:
                time.sleep(.1)
        else:
            raise RuntimeError("Local server did not become ready")
        if local:
            user.request("/auth/loopback-exchange", {"token": env["BOMCAD_LOOPBACK_TOKEN"]})
            user.owner_url = f"http://127.0.0.1:{port}/?loopback_token=" + env["BOMCAD_LOOPBACK_TOKEN"]
        yield user, Client(port)
    finally:
        child.terminate()
        child.wait(timeout=10)
