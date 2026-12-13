"""Isolated ixian process for local integration tests and benchmarks."""

import json
import os
import socket
import subprocess
import time
from contextlib import contextmanager
from pathlib import Path
from urllib.error import URLError
from urllib.request import ProxyHandler, Request, build_opener

ROOT = Path(__file__).resolve().parents[1]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))


def request(base, path, body=None):
    data = json.dumps(body).encode() if body is not None else None
    req = Request(base + path, data=data, headers={"Content-Type": "application/json"})
    with build_opener(ProxyHandler({})).open(req, timeout=10) as response:
        if response.headers.get_content_type() == "application/json":
            return json.load(response)
        return response.read()


@contextmanager
def serve(root, downloader, *, cache=None, profile="debug"):
    """Run on loopback with isolated scratch, cache, cookies and yt-dlp settings."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        host, port = sock.getsockname()
    base = f"http://{host}:{port}"
    executable = root / "yt-dlp"
    executable.write_text(downloader)
    executable.chmod(0o700)
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(root),
        "HOST": host,
        "PORT": str(port),
        "TMPDIR": str(root),
        "IXIAN_CACHE_DIR": str(cache) if cache else "off",
        "IXIAN_COOKIE_DIR": str(root / "ixian-cookies"),
        "YTDLP_PATH": str(executable),
        "YTDLP_PLUGIN_DIR": str(root / "no-plugins"),
        "RUST_LOG": "warn",
    }
    binary = TARGET / profile / "ixian"
    with subprocess.Popen([binary], env=env) as process:
        try:
            deadline = time.monotonic() + 15
            while process.poll() is None and time.monotonic() < deadline:
                try:
                    request(base, "/healthz")
                    break
                except URLError:
                    time.sleep(0.025)
            else:
                raise RuntimeError(f"ixian did not start (exit {process.poll()})")
            yield base
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                raise
            if process.returncode:
                raise RuntimeError(f"ixian exited with {process.returncode}")
