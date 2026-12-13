"""Loopback HTTP medians for the release binary, using one-byte media files."""

import argparse
import json
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from itertools import count
from pathlib import Path
from statistics import median

from server import request, serve

STUB = r"""#!/bin/sh
set -eu
if [ "$1" = "--version" ]; then echo fixture; exit 0; fi
while [ $# -gt 0 ] && [ "$1" != "-o" ]; do shift; done
file="$(dirname "$2")/example.mp4"
printf 'a' > "$file"
printf '%s\n' "$file"
"""


def populate(cache, entries):
    now = int(time.time())
    for i in range(entries):
        key = f"{i:064x}"
        directory = cache / "objects" / key
        directory.mkdir(parents=True)
        meta = dict(
            key=key, file="data.mp4", name="example.mp4", size=1,
            content_type="video/mp4", platform="youtube", created=now, last_used=now,
        )
        (directory / "meta.json").write_text(json.dumps(meta))
        (directory / meta["file"]).write_bytes(b"a")


def measure(call, samples):
    call()  # warm up
    timings = []
    for _ in range(samples):
        start = time.perf_counter_ns()
        call()
        timings.append((time.perf_counter_ns() - start) / 1e6)
    return round(median(timings), 3)


def benchmark(entries, samples):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        cache = root / "cache"
        populate(cache, entries)
        with serve(root, STUB, cache=cache, profile="release") as base:
            def health():
                return request(base, "/healthz")

            def stats():
                return request(base, "/cache/stats")

            def download(key):
                body = {"url": f"https://youtu.be/fixture{key}"}
                if request(base, "/download", body) != b"a":
                    raise RuntimeError("incorrect media response")

            serial = count()
            if stats()["entries"] != entries:
                raise RuntimeError("cache was not loaded")
            result = {
                "initial_entries": entries,
                "health_ms": measure(health, samples),
                "stats_ms": measure(stats, samples),
                "miss_ms": measure(lambda: download(next(serial)), samples),
                "hit_ms": measure(lambda: download(0), samples),
            }
            if stats()["hits"] != samples + 1:
                raise RuntimeError("expected warm cache hits")

            # Pair every hit with a new health request. A single background
            # poller can miss nearly all the samples in a short benchmark.
            with ThreadPoolExecutor(max_workers=1) as pool:
                timings = []
                for _ in range(samples):
                    polling = pool.submit(health)
                    time.sleep(0.005)
                    start = time.perf_counter_ns()
                    download(0)
                    timings.append((time.perf_counter_ns() - start) / 1e6)
                    polling.result()
                result["hit_5ms_after_health_start_ms"] = round(median(timings), 3)
            return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--entries", type=int, nargs="+", default=[0, 250, 1000, 3000])
    parser.add_argument("--samples", type=int, default=9)
    args = parser.parse_args()
    if args.samples < 1 or min(args.entries) < 0:
        parser.error("provide positive samples and nonnegative entry counts")
    for size in args.entries:
        print(json.dumps(benchmark(size, args.samples)), flush=True)
