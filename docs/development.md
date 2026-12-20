# Development & testing

## Architecture

- `src/main.rs` starts the service and coordinates shutdown. HTTP routes live in `src/api/`. The request, cookies and jobs modules handle validation, credential resolution and queueing. Both download paths use the executor in `src/download/`, the disk index in `src/cache/` and scratch leases in `src/scratch.rs`.

Requirements and configuration are in [Deployment & configuration](deployment.md).

## Tests

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The Rust suite uses local process stubs to cover the HTTP contract, subprocess cleanup,
queueing, shared downloads, cache recovery and eviction, and scratch ownership.

### Deterministic tests with tear

`cargo test` includes the [properties](../src/tear_props.rs) for URL normalization, cache
keys, cookies, requests and configuration. They use seed 42 by default. To run just
these tests or explore more inputs, use

```sh
cargo test --locked --bin ixian tear_props
PBT_SEED=11 PBT_MAX_RUNS=1000 cargo test --locked --bin ixian tear_props
```

For a failure, copy the printed `PBT_REPLAY=...` command to replay that property alone.
tear saves failures in `.tear-failures/`.

The [Rust host](../src/jobs/tear.rs) runs separately through the [tear CLI](https://github.com/anomalyco/tear).
Install the version pinned in Cargo and run both models as CI does.

```sh
cargo install --locked --git https://github.com/anomalyco/tear --tag v0.4.0 tear-cli
./scripts/test-tear
```

The script builds the test binary and selects its ignored host entry. By default it
runs 200 trials per model with seed 42 and `--schedule random`. Arguments replace
those defaults. To explore other schedules or replay a reported token, use

```sh
./scripts/test-tear --test jobs --seeds 3..5 --runs 200 --max-steps 25 --schedule pct
./scripts/test-tear --test single-flight --replay '<tpbt1_token>' --twice
```

- `jobs` checks queue positions, progress, completion notifications, cancellation,
  deadlines and the shared download limit.
- `single-flight` adds a temporary disk cache and a spare slot. It checks that one
  producer serves matching jobs and synchronous callers, and that a waiter retries
  after failure, cancellation, timeout or an oversized result.

tear orders up to three actions per round. Workers run on a single Tokio thread with
paused time. The host identifies jobs by submission order and controls yt-dlp at the
process boundary. Neither model launches media tools or contacts a platform.

### Loopback and plugin tests

Run the Python tests with the pinned yt-dlp version in an isolated environment using [uv](https://docs.astral.sh/uv/).

```sh
cargo build --locked --bin ixian
version=$(sed -n 's/^ARG YTDLP_VERSION=//p' Dockerfile)
uv run --no-project --isolated --with "yt-dlp==$version" python -m unittest discover -s tests -v
```

The integration tests substitute a loopback URL after validation, run yt-dlp with the
server's real arguments, pause a transfer to verify progress, and compare the returned
bytes for jobs and synchronous requests. They also use ffmpeg to generate a short video
and ffprobe to verify each audio download contains only the requested audio track.
The plugin tests use local URL and certificate fixtures. No platform access or
credentials are required.

### Cache benchmark

```sh
cargo build --release --locked --bin ixian
python3 tests/bench_cache.py --samples 9 --entries 0 250 1000 3000
```

The script seeds a temporary cache before each startup and reports median loopback times
in milliseconds for health, stats, misses, hits and hits started 5 ms after a health
request. The one-byte downloader stub isolates server overhead. Startup time, real network
transfers and transcoding are excluded. Compare release builds on the same machine using
the same arguments.

### Earlier live smoke tests

These public media results were recorded on 2026-10-27.

| platform | URL | result |
| --- | --- | --- |
| YouTube | `https://youtu.be/aqz-KE-bpKQ` | 28,864,389-byte MP4, H.264/AAC 640×360, 634.6 s |
| x.com | `https://x.com/i/web/status/910031516746514432` | 7,761,912-byte MP4 |
| Instagram | `https://www.instagram.com/reel/Chunk8-jurw/` | 1,949,801-byte MP4 |

Public URLs can disappear or become login-gated; use cookies when a platform asks for authentication.
