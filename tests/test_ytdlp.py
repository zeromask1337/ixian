"""Run the real yt-dlp parser and downloader without contacting a platform."""

import shlex
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from yt_dlp.version import __version__

from server import request, serve

PAYLOAD = bytes(range(256)) * 256
URL = "https://youtu.be/fixture"


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/fixture.mp4":
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "video/mp4")
        self.send_header("Content-Length", str(len(PAYLOAD)))
        self.end_headers()
        # Leave time for the test to observe an actual partial progress update.
        self.wfile.write(PAYLOAD[:32768])
        self.server.finish_transfer.wait(timeout=15)
        try:
            self.wfile.write(PAYLOAD[32768:])
        except (BrokenPipeError, ConnectionResetError):
            pass  # The generic extractor can close its initial probe early.

    def log_message(self, *_):
        pass


def wrapper(port):
    # The public API validates platform URLs. Substitute only that one URL
    # after validation, preserving ixian's exact options and their order.
    return f"""#!/bin/sh
exec {shlex.quote(sys.executable)} -c '
import os, sys
args = sys.argv[1:]
if args != ["--version"]:
    assert args[args.index("--"):] == ["--", "{URL}"], args
    args[-1] = "http://127.0.0.1:{port}/fixture.mp4"
os.execv(sys.executable, [sys.executable, "-m", "yt_dlp", "--ignore-config",
    "--no-plugin-dirs", "--no-cache-dir", *args])
' "$@"
"""


def wait_for(base, path, predicate):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        job = request(base, path)
        if predicate(job):
            return job
        if job["status"] in ("failed", "done", "cancelled"):
            raise AssertionError(f"unexpected terminal state {job}")
        time.sleep(0.025)
    raise AssertionError(f"timed out waiting for job {job}")


class RealDownloader(unittest.TestCase):
    def test_job_progress_and_file(self):
        with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(
            ("127.0.0.1", 0), Fixture
        ) as server:
            server.finish_transfer = threading.Event()
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            root = Path(tmp)
            sentinel = root / "ixian-cookies" / "keep"
            sentinel.parent.mkdir()
            sentinel.write_bytes(b"persistent")
            try:
                with serve(root, wrapper(server.server_port)) as base:
                    self.assertEqual(request(base, "/healthz")["ytdlp_version"], __version__)
                    self.assertEqual(sentinel.read_bytes(), b"persistent")
                    body = {"url": URL, "format": "b"}
                    created = request(base, "/jobs", body)
                    path = f"/jobs/{created['id']}"
                    job = wait_for(base, path, lambda j: j["bytes"] > 0)
                    self.assertEqual(job["status"], "running")
                    self.assertEqual(job["total_bytes"], len(PAYLOAD))
                    self.assertTrue(0 < job["progress"] < 100)
                    server.finish_transfer.set()
                    job = wait_for(base, path, lambda j: j["status"] == "done")
                    self.assertEqual(job["bytes"], len(PAYLOAD))
                    self.assertEqual(request(base, path + "/file"), PAYLOAD)
                    self.assertEqual(request(base, "/download", body), PAYLOAD)
            finally:
                server.finish_transfer.set()
                server.shutdown()
                thread.join()
